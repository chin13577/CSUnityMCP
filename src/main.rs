//! MCP server that reads, tests and edits a Unity project without needing the editor open.

mod csharp;
mod code;
mod edit;
mod game;
mod index;
mod jobs;
mod query;
mod record;
mod scene;
mod undo;
mod unity;
mod yaml;

use index::Index;
use jobs::{Jobs, TestPlan};
use edit::{Change, History, Plan};
use game::{Game, Wanted};
use query::Page;
use rmcp::handler::server::{router::tool::ToolRouter, wrapper::Parameters};
use rmcp::handler::server::tool::{InputResponses, RequestState};
use rmcp::model::{
    CallToolResponse, CallToolResult, ContentBlock, ElicitRequest, ElicitRequestParams, ElicitationAction, ElicitationSchema, Implementation, InputRequest,
    InputRequests, InputRequiredResult, ServerCapabilities, ServerConfig,
};
use rmcp::service::{ElicitationMode, RequestContext};
use rmcp::{RoleServer, ServerHandler, ServiceExt, schemars, tool, tool_handler, tool_router};
use serde::Deserialize;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Reply = Result<String, String>;

/// On one line, and not too long for a question.
fn flat(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > n { s.chars().take(n).collect::<String>() + "..." } else { s }
}

/// What the job of run_csharp is called.
const CODE: &str = "C# code";
const RECORDING: &str = "recording the game";

#[derive(Deserialize, schemars::JsonSchema)]
struct OutlineArgs {
    /// Prefab or scene: a path such as Assets/UI/Shop.prefab, a unique file name, or a GUID.
    asset: String,
    /// Show only this object and what is below it: Root/Panel/Button, a unique name, or &id.
    under: Option<String>,
    /// How many levels of children to show. Default 4.
    depth: Option<usize>,
    /// Objects per answer. Default 80.
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ValuesArgs {
    /// Prefab, scene, material, .asset or other Unity text asset: path, unique file name, or GUID.
    asset: String,
    /// Object in a prefab or scene: Root/Panel/Button, a unique name, or &id. Default: the single root.
    object: Option<String>,
    /// Only this component, by type or script name, such as Image or PlayerHealth.
    component: Option<String>,
    /// Only this field, such as m_Color.r or rewards[2].amount. For an object of a nested prefab this also tells
    /// which prefabs set it, and to what.
    field: Option<String>,
    /// List elements to show per list. Default 10.
    max_items: Option<usize>,
    /// true: instead list every value that this file overrides on its nested prefabs, on the object and all below it,
    /// next to what the nested prefab holds. Default object: the whole file.
    overrides: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct FindArgs {
    /// Part of the object's name; upper and lower case are the same.
    name: Option<String>,
    /// Component type or script class the object must have, such as Button or EnemySpawner.
    component: Option<String>,
    /// Search only below this folder.
    folder: Option<String>,
    /// Matches per answer. Default 40.
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Clone, Copy, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Direction {
    UsedBy,
    Uses,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct LinksArgs {
    /// Any asset, scripts included: path, unique file name, or GUID.
    asset: String,
    /// used_by (default): files that refer to it, and where. uses: assets it refers to.
    direction: Option<Direction>,
    /// Files per answer. Default 30.
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct BrokenArgs {
    /// Check only below this folder. The whole project includes demo content of plugins.
    folder: Option<String>,
    /// script, object, asset, or unsure. Default: all certain ones.
    kind: Option<String>,
    /// Problems per answer. Default 40.
    limit: Option<usize>,
    offset: Option<usize>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct CompileArgs {
    /// Only this assembly and what it depends on. Default: the whole project.
    assembly: Option<String>,
    /// List warnings too, not just their number.
    warnings: Option<bool>,
}

#[derive(Clone, Copy, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Edit,
    Play,
    Both,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct TestArgs {
    /// edit, play, or both.
    mode: Mode,
    /// Full test names, such as Game.Tests.InventoryTests.AddsItem. Default: all.
    tests: Option<Vec<String>>,
    /// All tests of these classes, such as InventoryTests, or Game.Tests.InventoryTests if several have that name.
    /// Together with tests, both are run.
    classes: Option<Vec<String>>,
    /// Test assembly names. Default: all.
    assemblies: Option<Vec<String>>,
    /// If Unity has to be opened for this: true gives it the graphics card, for tests that draw or read a picture back.
    /// Default false, which takes much less memory. One that the user opened always has it.
    graphics: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct JobArgs {
    /// Job number. Default: the latest job.
    job: Option<usize>,
    /// Wait up to this many seconds for it to finish. Default 20, at most 50.
    wait_seconds: Option<u64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct CancelArgs {
    /// Job number. Default: the latest job.
    job: Option<usize>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ChangeArg {
    /// Object in a prefab or scene: Root/Panel/Button, a unique name, or &id. Default: the single root.
    object: Option<String>,
    /// Component type or script name. With several of a kind, Image#2 is the second. Default: the GameObject itself.
    component: Option<String>,
    /// A stored value or group of values, such as speed, m_Color, m_Color.r or rewards[2].amount.
    field: String,
    /// Number, text, or true/false. For a reference: {"asset": "Assets/x.mat"} (add "part" for one sprite of a sheet),
    /// {"object": "Root/Child", "component": "Button"} in the same file, or null to clear it.
    /// A whole group at once: {"x": 1, "y": 2}, which may name only some of its values, or [1, 2] with all of them.
    /// A colour also takes "#RRGGBB", which leaves alpha as it is, or "#RRGGBBAA".
    #[serde(default, deserialize_with = "given")]
    // Leaving it out does not mean null.
    #[schemars(transform = |s: &mut schemars::Schema| { s.remove("default"); })]
    value: Option<serde_json::Value>,
    /// true, instead of value: remove what this file overrides in the field, such as m_AnchorMin or a whole list, so
    /// that the nested prefab's own value holds again. component_values with overrides=true lists the candidates.
    drop_override: Option<bool>,
}

/// Tells null, which clears a reference, from no value at all.
fn given<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<serde_json::Value>, D::Error> {
    serde_json::Value::deserialize(d).map(Some)
}

impl ChangeArg {
    fn change(self) -> Result<Change, String> {
        let value = match (self.value, self.drop_override == Some(true)) {
            (None | Some(serde_json::Value::Null), true) => None,
            (Some(_), true) => return Err(format!("{}: give value or drop_override, not both.", self.field)),
            (None, false) => return Err(format!("{} needs a value, or drop_override=true to go back to what the nested prefab holds.", self.field)),
            (v, false) => v,
        };
        Ok(Change { object: self.object, component: self.component, field: self.field, value })
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
struct PreviewArgs {
    /// Prefab, scene, material or .asset file inside Assets: path, unique file name, or GUID.
    asset: String,
    changes: Vec<ChangeArg>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ApplyArgs {
    /// Number given by change_preview.
    preview: usize,
    /// Whether to stop and ask the user first; you decide. false: the user clearly asked for this change, or
    /// told you to carry on without them (for example, they are away or asleep). true: you had to guess the object
    /// or the value, or it goes beyond what they asked for, and they are around to answer.
    ask_user: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct UndoArgs {
    /// Number given by change_apply or run_csharp. Default: the latest change.
    change: Option<usize>,
    /// Whether to stop and ask the user first; you decide. false: the user clearly asked for this change, or
    /// told you to carry on without them (for example, they are away or asleep). true: you had to guess the object
    /// or the value, or it goes beyond what they asked for, and they are around to answer.
    ask_user: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct ConsoleArgs {
    /// Also ordinary messages and warnings. Default: errors, exceptions and failed asserts only.
    all: Option<bool>,
    /// Only messages that contain this text, also in the stack.
    contains: Option<String>,
    /// Only messages after this number, which every answer gives.
    since: Option<u32>,
    /// Newest messages to show. Default 20.
    limit: Option<usize>,
    /// Show the whole stack. Default: only the first line of the project's own code.
    stack: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum PlayAction {
    Start,
    Stop,
    Status,
    /// Continue after the game was paused by an error.
    Resume,
    /// Close the Unity that csunitymcp opened. Never one the user opened. Without a window, copies of unsaved work
    /// are kept outside the project; save it before if it should stay.
    CloseUnity,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct PlayArgs {
    action: PlayAction,
    /// For start: scene to begin with, by path or unique name. Default: what Unity's Play button starts.
    scene: Option<String>,
    /// For start and stop, when the user started the running game themselves. Without this it is left alone.
    /// false: only when the user clearly said that their game may be stopped. true: they are asked first.
    /// start then ends their game and starts a new one.
    ask_user: Option<bool>,
    /// For start: true when you will use game_screenshot or game_video. Default false, which takes much less memory;
    /// ui_action, game_wait, game_record and console_log work without it. A Unity that the user opened always has graphics.
    graphics: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct PictureArgs {
    /// Wait this long first, for loading or animations. At most 30.
    after_seconds: Option<f64>,
    /// Several sizes of the Game view on one sheet, such as [[1206, 2622], [1536, 2048]], at most 8. Its own size is put back.
    sizes: Option<Vec<[u32; 2]>>,
    /// How something moves: this many pictures, 2 to 30, over `seconds`, on one sheet with the time of each. Needs a running game.
    frames: Option<u32>,
    /// For frames: over how long. Default 0.5, at most 10.
    seconds: Option<f64>,
    /// For frames: count seconds in the time of the game, which goes on by 1/fps s in every frame, 10 to 120. Then the
    /// same picture of two runs shows the same moment, however slow the computer is. Without it, real time.
    fps: Option<u32>,
    /// For frames: click this first, named as in ui_action, and begin right after it. In a game the user started,
    /// use ui_action with ask_user once before.
    click: Option<String>,
}

#[derive(Clone, Copy, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Until {
    /// The target can be clicked: it is there, nothing covers it, and it no longer moves.
    Usable,
    /// The target is to be seen, whether it can be clicked or not.
    Shown,
    /// The target is not to be seen any more, such as a loading screen.
    Gone,
    /// The target is a text, or part of one, and is to be seen somewhere.
    Text,
    /// The target is a scene, by path or name, and is loaded.
    Scene,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct WaitArgs {
    until: Until,
    /// For usable: as in ui_action. For shown and gone: the path of any UI object, or the end of it.
    target: String,
    /// Give up after this long. Default 60, at most 600.
    seconds: Option<u64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct OddArgs {
    /// Prefab or scene: path, unique file name, or GUID.
    asset: String,
    /// Objects that should be alike: a name or the end of a path; * stands for any part of a name, as in *Btn/Label.
    objects: String,
    /// Only this component, by type or script name.
    component: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum UiAct {
    /// Show what can be clicked now, and why other things cannot.
    List,
    Click,
    /// Fill in a text field.
    Type,
    /// Scroll a list until the target is in view.
    Reveal,
    /// Real position and size of a UI object and all in it, in canvas units and pixels, with anchors, and for
    /// images the part without transparent border. Says why something cannot be seen, which object is to blame, and
    /// in which file that is stored. Works outside Play Mode too. target is any object, not only clickable ones.
    Measure,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct UiArgs {
    action: UiAct,
    /// Path from list, the end of a path, or the text on the button. For list: only what contains this.
    target: Option<String>,
    /// For type: the new text.
    text: Option<String>,
    /// For click without target: [x, y] in pixels of the latest game_screenshot, from its top left.
    at: Option<[f64; 2]>,
    /// For a running game that the user started themselves. Without this it is not touched.
    /// false: only when the user clearly said that you may use their game. true: they are asked first.
    /// Needed once; then it holds until that game ends. list never needs it.
    ask_user: Option<bool>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct VideoArgs {
    /// Length in seconds of game time, at most 60. Default 5. With code, it ends earlier when what the code awaits has ended.
    seconds: Option<f32>,
    /// Sets off what is to be seen, right after the first picture: a click, named as in ui_action.
    click: Option<String>,
    /// The same with C# code, as in run_csharp. If it calls Record(), the video begins there, so that loading a scene
    /// and getting it ready is not in it.
    code: Option<String>,
    /// Instead of code: a file that holds it, as in run_csharp.
    file: Option<String>,
    /// With code or file: one short sentence for the user, in their language, about what it does.
    purpose: Option<String>,
    /// Needed with code or file, with the meaning it has in run_csharp.
    ask_user: Option<bool>,
    /// Frames per second, 10 to 60, default 30.
    fps: Option<u32>,
    /// Pixels on the longer side, 320 to 1920, default 960, which is quick. More only for fine details. Never more than the game draws.
    longer_side: Option<u32>,
    /// Starts UnityEngine.Random with this number at the first picture, so that two videos draw the same lots.
    seed: Option<i32>,
    /// Name to keep the video under, such as before. Replaces one of that name. Default latest.
    name: Option<String>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct RecordArgs {
    /// What to record: names as in the hierarchy, or ends of paths such as Arena/Hero, at most 20. Ones that appear later
    /// are recorded from then on, copies as Hero, Hero#2 and so on. Each gets its position, whether it is active, and the
    /// state of its Animator with its normalised time. Leave it out to only compare two recordings.
    objects: Option<Vec<String>>,
    /// More to record of each object: Component.member, such as Health.current or Unit.target.name, also private ones, at most 20.
    values: Option<Vec<String>>,
    /// Sets off what is to be recorded, right after frame 0: a click, named as in ui_action.
    click: Option<String>,
    /// The same with C# code, as in run_csharp. The recording ends when what it awaits has ended.
    /// Whatever moved before frame 0 is elsewhere in every run. So let the code load the scene anew, wait until it is
    /// ready, and call Record(): frame 0 is the frame of that call, and what comes before is not recorded.
    code: Option<String>,
    /// Instead of code: a file that holds it, as in run_csharp.
    file: Option<String>,
    /// With code or file: one short sentence for the user, in their language, about what it does.
    purpose: Option<String>,
    /// Needed with code or file, with the meaning it has in run_csharp.
    ask_user: Option<bool>,
    /// How many frames after the first. Default 120, at most 3600.
    frames: Option<u32>,
    /// Frames per second of game time, 10 to 120, default 30. Must be the same in recordings that are compared.
    fps: Option<u32>,
    /// Starts UnityEngine.Random with this number at frame 0, so that two runs draw the same lots.
    seed: Option<i32>,
    /// Name to keep the recording under, such as before. Replaces one of that name. Default latest.
    name: Option<String>,
    /// Name of an earlier recording to compare this one with.
    compare_to: Option<String>,
    /// Numbers that differ by no more than this count as alike. Default 0.001.
    tolerance: Option<f64>,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct CodeArgs {
    /// C# statements, as in a method body; return a value to see it. using lines may stand at the top.
    /// UnityEngine, UnityEditor, their SceneManagement, System, IO, Linq and Generic are already there.
    /// It may take many frames and load scenes: use await, or return what a function such as async UniTask<string> Go()
    /// or IEnumerator Go() gives. Then the answer comes when that has ended, with its result or exception.
    /// Outside Play Mode, Awaitable and EditorApplication.delayCall stand still while Unity is in the background:
    /// use UniTask.Delay or System.Threading.Tasks.Task.Delay there.
    code: Option<String>,
    /// Instead of code: a file that holds it, with the full path or one from the project folder. For long code that is
    /// run again and again. Keep it outside Assets, because Unity would compile it there.
    file: Option<String>,
    /// One short sentence for the user, in their language: what the code does and what it changes.
    purpose: String,
    /// true: the user is asked first. false only if the code just reads, or does exactly what the user
    /// asked for or left to you. When you had to guess, or it goes beyond the request: true.
    ask_user: bool,
    /// Without this, nothing runs while the user has unsaved work or plays a game they started. true: run beside it.
    /// Only when the user agreed to that; when you are not sure, set ask_user=true as well, and the question tells them.
    /// Beside unsaved work, code that saves, opens or closes scenes or calls AssetDatabase.SaveAssets needs ask_user=true,
    /// because that saves or loses their work. AssetDatabase.SaveAssetIfDirty saves a single asset.
    beside_user: Option<bool>,
    /// The code is stopped after this long. Default 30, at most 600. What it awaits can only be stopped if it is given
    /// Stop, a CancellationToken that is there for this: await UniTask.Delay(1000, cancellationToken: Stop).
    seconds: Option<u64>,
    /// If Unity has to be opened for this: true gives it the graphics card, for code that draws or reads a picture back.
    /// Default false, which takes much less memory. One that the user opened always has it.
    graphics: Option<bool>,
}

/// What a call brings along for asking the user.
struct Asker {
    context: RequestContext<RoleServer>,
    state: Option<String>,
    replies: Option<rmcp::model::InputResponses>,
}

type Asked = Result<CallToolResponse, String>;

fn said(text: String) -> CallToolResponse {
    CallToolResult::success(vec![ContentBlock::text(text)]).into()
}

#[derive(Clone)]
struct Server {
    previews: Arc<Mutex<Vec<Option<Plan>>>>,
    /// Questions sent to the user and not answered yet: handle, and what about.
    questions: Arc<Mutex<HashMap<String, String>>>,
    index: Arc<Mutex<Index>>,
    jobs: Arc<Jobs>,
    game: Arc<Game>,
    root: PathBuf,
    tool_router: ToolRouter<Self>,
}

fn page(offset: Option<usize>, limit: Option<usize>, default: usize) -> Page {
    Page { offset: offset.unwrap_or(0), limit: limit.unwrap_or(default).clamp(1, 500) }
}

impl Server {
    /// Runs a question against an index that matches the disk right now.
    async fn ask(&self, f: impl FnOnce(&Index) -> Reply + Send + 'static) -> Reply {
        let index = self.index.clone();
        tokio::task::spawn_blocking(move || {
            let mut ix = index.lock().unwrap_or_else(|e| e.into_inner());
            ix.refresh();
            f(&ix)
        })
        .await
        .map_err(|_| "csunitymcp hit an internal error while answering; the project was not changed.".to_string())?
    }

    /// Puts the question to the user, not to the model. Only a clear yes counts.
    /// Since protocol 2026-07-28 the question is the answer to the call, and the
    /// client repeats the call with the user's reply. Then this returns the
    /// question to send back. Older clients are asked while the call waits.
    async fn approved(&self, asker: Asker, subject: String, question: String) -> Result<Option<InputRequiredResult>, String> {
        const NO: &str = "Nothing was written or run. Do not make this change in another way, such as editing the file directly; tell the user instead.";
        let judge = |yes: bool| if yes { Ok(None) } else { Err(format!("The user did not approve. {NO}")) };
        let form = ElicitRequestParams::FormElicitationParams {
            meta: None,
            message: question,
            requested_schema: ElicitationSchema::new(Default::default()),
        };
        if let Some(handle) = asker.state {
            // Each question can be answered once, and only for what it was about.
            let asked = self.questions.lock().unwrap_or_else(|e| e.into_inner()).remove(&handle);
            if asked.as_ref() != Some(&subject) {
                return Err(format!("This approval does not belong to an open question. {NO}"));
            }
            let reply = asker.replies.as_ref().and_then(|r| r.get("approve"));
            return judge(reply.and_then(|r| r["action"].as_str()) == Some("accept"));
        }
        let now = asker.context.meta.client_capabilities().and_then(|c| c.elicitation).is_some_and(|e| e.supports_form());
        if now {
            let mut open = self.questions.lock().unwrap_or_else(|e| e.into_inner());
            let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let handle = format!("{time}-{}", open.len());
            open.insert(handle.clone(), subject);
            let ask = InputRequests::from([("approve".to_string(), InputRequest::Elicitation(ElicitRequest::new(form)))]);
            return Ok(Some(InputRequiredResult::new(Some(ask), Some(handle))));
        }
        let peer = &asker.context.peer;
        if !peer.supported_elicitation_modes().contains(&ElicitationMode::Form) {
            return Err(format!("This MCP client cannot show the user a question. Nothing was written. Ask the user in the conversation instead."));
        }
        match peer.create_elicitation_with_timeout(form, Some(Duration::from_secs(600))).await {
            Ok(r) => judge(r.action == ElicitationAction::Accept),
            Err(e) => Err(format!("No answer from the user: {e}. {NO}")),
        }
    }

    /// Keeps a copy for undo, then writes.
    async fn write(&self, path: String, before: Vec<u8>, after: Vec<u8>) -> Reply {
        let root = self.root.clone();
        let index = self.index.clone();
        tokio::task::spawn_blocking(move || {
            // Holding the index keeps two writes from running at once.
            let _one = index.lock().unwrap_or_else(|e| e.into_inner());
            let history = History::new(&root);
            let n = history.add(&path, &before, &after)?;
            match edit::store(&root, &path, &before, &after) {
                Ok(how) => Ok(format!("Change {n} written to {path} in {}. {how}\nchange_undo with change={n} puts it back.", root.display())),
                Err(e) => {
                    if std::fs::read(root.join(&path)).is_ok_and(|b| b == before) {
                        history.remove(n);
                        return Err(e);
                    }
                    Err(format!("{e}\n{path} differs from before this attempt. Its previous contents are kept in {}.", history.copy_of(n).display()))
                }
            }
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn editor(&self) -> Result<Option<PathBuf>, String> {
        let index = self.index.clone();
        tokio::task::spawn_blocking(move || index.lock().unwrap_or_else(|e| e.into_inner()).editor_exe()).await.map_err(|e| e.to_string())
    }

    /// Runs something that waits for Unity.
    async fn unity<T: Send + 'static>(&self, f: impl FnOnce(&std::path::Path) -> Result<T, String> + Send + 'static) -> Result<T, String> {
        let root = self.root.clone();
        tokio::task::spawn_blocking(move || f(&root)).await.map_err(|e| e.to_string())?
    }

    /// The code to run, and where it comes from.
    fn code(&self, code: Option<String>, file: Option<&String>) -> Result<(String, String), String> {
        let (code, from) = match (code, file) {
            (Some(c), None) => (c, String::new()),
            (None, Some(f)) => (code::read(&self.root, f)?, format!(" from {f}")),
            _ => return Err("Give either code or file.".into()),
        };
        if code.trim().is_empty() { Err("There is no code to run.".into()) } else { Ok((code, from)) }
    }

    /// Asks the user about code; `near` tells what of theirs it runs beside.
    async fn may_run(&self, asker: Asker, code: &str, from: &str, purpose: &str, near: &str) -> Result<Option<InputRequiredResult>, String> {
        let question = format!("Run C# code in Unity, project {}? {}{near}\nThe code{from}, {} lines: {}", self.root.display(), flat(purpose, 160), code.trim().lines().count(), flat(code, 400));
        self.approved(asker, format!("run {code}"), question).await
    }

    /// The code that is to set off what is recorded, if any, once the user has agreed to it.
    async fn set_off(&self, asker: Asker, click: bool, code: Option<String>, file: Option<String>, purpose: Option<String>, ask_user: Option<bool>) -> Result<ControlFlow<InputRequiredResult, Option<String>>, String> {
        if code.is_none() && file.is_none() {
            return Ok(ControlFlow::Continue(None));
        }
        if click {
            return Err("Give click or code, not both. Code can click by itself.".into());
        }
        let (code, from) = self.code(code, file.as_ref())?;
        let (Some(ask), Some(purpose)) = (ask_user, purpose) else {
            return Err("With code, purpose and ask_user are needed, as in run_csharp.".into());
        };
        if ask && let Some(ask) = self.may_run(asker, &code, &from, &purpose, "").await? {
            return Ok(ControlFlow::Break(ask));
        }
        Ok(ControlFlow::Continue(Some(code)))
    }

    /// Unity does one thing at a time: while C# code goes on there, it takes no
    /// other request, and asking would only end in "it does not react".
    fn free(&self) -> Result<(), String> {
        match self.jobs.get(None) {
            Ok(j) if j.running() && (j.what == CODE || j.what == RECORDING) => {
                Err(format!("Job {} ({}) is still running in Unity, which does one thing at a time. Wait for it with job_status, or stop it with job_cancel.", j.id, j.what))
            }
            _ => Ok(()),
        }
    }

    async fn wait(job: jobs::Job, seconds: u64) -> Reply {
        tokio::task::spawn_blocking(move || job.report(Duration::from_secs(seconds))).await.map_err(|e| e.to_string())
    }
}

#[tool_router]
impl Server {
    #[tool(description = "Show how a Unity prefab or scene is built: objects, nesting, components, and what is switched off. Nested prefabs and variants are shown merged.", annotations(read_only_hint = true))]
    async fn asset_outline(&self, Parameters(a): Parameters<OutlineArgs>) -> Reply {
        self.ask(move |ix| query::outline(ix, &a.asset, a.under.as_deref(), a.depth.unwrap_or(4), &page(a.offset, a.limit, 80))).await
    }

    #[tool(description = "Show the stored values of components on one object, or of a material, ScriptableObject or other text asset. References appear as names and paths. Values this file overrides on a nested prefab are marked *, with what the prefab holds.", annotations(read_only_hint = true))]
    async fn component_values(&self, Parameters(a): Parameters<ValuesArgs>) -> Reply {
        self.ask(move |ix| {
            if a.overrides == Some(true) {
                return query::overridden(ix, &a.asset, a.object.as_deref(), a.component.as_deref(), a.field.as_deref());
            }
            query::values(ix, &a.asset, a.object.as_deref(), a.component.as_deref(), a.field.as_deref(), a.max_items.unwrap_or(10))
        })
        .await
    }

    #[tool(description = "Find the odd one out: compares the stored values of similar objects in one prefab or scene, such as all labels of a menu, and lists those in which a few differ from most.", annotations(read_only_hint = true))]
    async fn odd_values(&self, Parameters(a): Parameters<OddArgs>) -> Reply {
        self.ask(move |ix| query::odd(ix, &a.asset, &a.objects, a.component.as_deref())).await
    }

    #[tool(description = "Find objects in all prefabs and scenes by name, by component or script, or both. Files that contain them through nested prefabs are listed too, so one call gives every file.", annotations(read_only_hint = true))]
    async fn find_objects(&self, Parameters(a): Parameters<FindArgs>) -> Reply {
        self.ask(move |ix| query::find(ix, a.name.as_deref(), a.component.as_deref(), a.folder.as_deref(), &page(a.offset, a.limit, 40))).await
    }

    #[tool(description = "Show where an asset is used, or which assets it uses. Good before renaming, deleting or changing something.", annotations(read_only_hint = true))]
    async fn asset_links(&self, Parameters(a): Parameters<LinksArgs>) -> Reply {
        let uses = matches!(a.direction, Some(Direction::Uses));
        self.ask(move |ix| query::links(ix, &a.asset, uses, &page(a.offset, a.limit, 30))).await
    }

    #[tool(description = "List broken references: missing scripts, missing assets, and links to objects that no longer exist.", annotations(read_only_hint = true))]
    async fn broken_links(&self, Parameters(a): Parameters<BrokenArgs>) -> Reply {
        self.ask(move |ix| query::broken(ix, a.folder.as_deref(), a.kind.as_deref(), &page(a.offset, a.limit, 40))).await
    }

    #[tool(description = "Check whether the C# code compiles and list errors with file and line. Does not need Unity and writes nothing into the project. Answers at once if quick, otherwise returns a job to follow with job_status.", annotations(read_only_hint = true))]
    async fn compile_check(&self, Parameters(a): Parameters<CompileArgs>) -> Reply {
        let scripts = self
            .ask(|ix| {
                let own = |p: &&String| p.starts_with("Assets/") && p.ends_with(".cs");
                Ok(ix.files.keys().filter(own).cloned().collect::<Vec<_>>().join("\n"))
            })
            .await?;
        let root = self.root.clone();
        let job = self.jobs.start("compile", move |j| {
            jobs::compile(j, &root, a.assembly, a.warnings.unwrap_or(false), scripts.lines().map(str::to_string).collect())
        })?;
        Self::wait(job, 45).await
    }

    #[tool(description = "Run Unity tests: all, or those of some classes. Reports how many passed, each failure with its message, and which project files changed meanwhile. Uses the Unity editor if the project is open in it, otherwise starts Unity without a window. Returns a job to follow with job_status.")]
    async fn run_tests(&self, Parameters(a): Parameters<TestArgs>) -> Reply {
        let editor = self.editor().await?;
        let plan = TestPlan {
            modes: match a.mode {
                Mode::Edit => vec![false],
                Mode::Play => vec![true],
                Mode::Both => vec![false, true],
            },
            tests: a.tests.unwrap_or_default(),
            classes: a.classes.unwrap_or_default(),
            assemblies: a.assemblies.unwrap_or_default(),
            graphics: a.graphics.unwrap_or(false),
        };
        let root = self.root.clone();
        let job = self.jobs.start("tests", move |j| game::telling(&root, || jobs::tests(j, &root, editor, plan)))?;
        Self::wait(job, 25).await
    }

    #[tool(description = "Prepare changes to stored values in one prefab, scene, material or .asset file and show exactly which lines would change. Writes nothing. Changes on objects of a nested prefab become overrides in this file; drop_override removes such overrides.", annotations(read_only_hint = true))]
    async fn change_preview(&self, Parameters(a): Parameters<PreviewArgs>) -> Reply {
        let (previews, root) = (self.previews.clone(), self.root.clone());
        self.ask(move |ix| {
            let list = a.changes.into_iter().map(ChangeArg::change).collect::<Result<Vec<Change>, String>>()?;
            let plan = edit::plan(ix, &a.asset, &list)?;
            let mut all = previews.lock().unwrap_or_else(|e| e.into_inner());
            let text = format!("Preview {} for {}. Nothing has been written.\n{}If you are going to ask the user, show them every change listed here first, because the question has room for only a few.", all.len() + 1, root.display(), plan.report);
            all.push(Some(plan));
            // Each holds the whole file twice.
            if let Some(old) = all.len().checked_sub(6) {
                all[old] = None;
            }
            Ok(text)
        })
        .await
    }

    #[tool(description = "Write a prepared change to disk. You decide with ask_user whether the user is asked first. Refused when the file changed after the preview, or when Unity has unsaved work in it.")]
    async fn change_apply(&self, context: RequestContext<RoleServer>, RequestState(state): RequestState, InputResponses(replies): InputResponses, Parameters(a): Parameters<ApplyArgs>) -> Asked {
        self.free()?;
        let asker = a.ask_user.then_some(Asker { context, state, replies });
        let slot = a.preview.wrapping_sub(1);
        let plan = self.previews.lock().unwrap_or_else(|e| e.into_inner()).get(slot).cloned().flatten();
        let plan = plan.ok_or(format!("There is no open preview {}. Use change_preview first.", a.preview))?;
        let what = if plan.items.len() == 1 { "this change".into() } else { format!("{} changes", plan.items.len()) };
        let question = edit::question(&format!("Write {what} to {} in {}?", plan.path, self.root.display()), &plan.items);
        if let Some(asker) = asker
            && let Some(ask) = self.approved(asker, format!("apply {}", a.preview), question).await? {
            return Ok(ask.into());
        }
        let done = self.write(plan.path, plan.before, plan.after).await?;
        self.previews.lock().unwrap_or_else(|e| e.into_inner())[slot] = None;
        Ok(said(done))
    }

    #[tool(description = "Put files back to how they were before a change made with change_apply or run_csharp. You decide with ask_user whether the user is asked first. Refused when the file was changed again since.")]
    async fn change_undo(&self, context: RequestContext<RoleServer>, RequestState(state): RequestState, InputResponses(replies): InputResponses, Parameters(a): Parameters<UndoArgs>) -> Asked {
        self.free()?;
        let asker = a.ask_user.then_some(Asker { context, state, replies });
        if let Some((n, items)) = History::new(&self.root).get_all(a.change)? {
            let list = undo::describe(&items);
            let question = edit::question(&format!("Undo change {n}, made by C# code, in {} files of {}?", items.len(), self.root.display()), &list);
            if let Some(asker) = asker
                && let Some(ask) = self.approved(asker, format!("undo {n}"), question).await? {
                return Ok(ask.into());
            }
            let index = self.index.clone();
            let done = self.unity(move |root| {
                // Holding the index keeps two writes from running at once.
                let _one = index.lock().unwrap_or_else(|e| e.into_inner());
                let how = undo::restore(root, &items)?;
                let back: Vec<edit::Item> = items.into_iter().map(|i| edit::Item { path: i.path, before: i.after, after: i.before }).collect();
                let again = History::new(root).add_all(&back).map_or(String::new(), |m| format!("\nThis is change {m}; undoing that brings the changes of {n} back."));
                let more = if list.len() > 30 { format!("\n  ... {} more", list.len() - 30) } else { String::new() };
                Ok(format!("Change {n} was undone. {how}\n  {}{more}{again}", list[..list.len().min(30)].join("\n  ")))
            });
            return Ok(said(done.await?));
        }
        let (n, path, before, after) = History::new(&self.root).get(a.change)?;
        if std::fs::read(self.root.join(&path)).map_err(|e| format!("cannot open {path}: {e}"))? != after {
            return Err(format!("{path} is no longer as change {n} left it, so it was not touched."));
        }
        let question = edit::question(&format!("Undo change {n} in {path} of {}?", self.root.display()), &edit::differences(&after, &before));
        if let Some(asker) = asker
            && let Some(ask) = self.approved(asker, format!("undo {n}"), question).await? {
            return Ok(ask.into());
        }
        Ok(said(self.write(path, after, before).await?))
    }

    #[tool(description = "Read Unity's console: errors by default, with file and line, repeated ones counted. Also works after Unity was closed.", annotations(read_only_hint = true))]
    async fn console_log(&self, Parameters(a): Parameters<ConsoleArgs>) -> Reply {
        let wanted = Wanted {
            all: a.all.unwrap_or(false),
            contains: a.contains,
            since: a.since,
            limit: a.limit.unwrap_or(20).clamp(1, 200),
            stack: a.stack.unwrap_or(false),
        };
        self.unity(move |root| game::console(root, wanted)).await
    }

    #[tool(description = "Start or stop the game in Unity's Play Mode. Opens Unity without a window if the project is closed; to take pictures then, start with graphics=true. The game talks to the servers and accounts it is set up for, so start it only when the user asked for that or left the work to you; otherwise tell the user and ask first. A game the user started is stopped only when they agree, see ask_user; offer that instead of sending them to Unity.")]
    async fn play_mode(&self, context: RequestContext<RoleServer>, RequestState(state): RequestState, InputResponses(replies): InputResponses, Parameters(a): Parameters<PlayArgs>) -> Asked {
        self.free()?;
        let game = self.game.clone();
        let starting = matches!(a.action, PlayAction::Start);
        let theirs = match a.ask_user {
            Some(_) if starting || matches!(a.action, PlayAction::Stop) => self.unity(game::theirs).await?.game,
            _ => false,
        };
        if theirs && a.ask_user == Some(true) {
            let question = format!("Stop the game you are playing in Unity{}?\nWhat is going on in it now will be lost.", if starting { " and start a new one" } else { "" });
            if let Some(ask) = self.approved(Asker { context, state, replies }, format!("stop the user's game, start: {starting}"), question).await? {
                return Ok(ask.into());
            }
        }
        let done = match a.action {
            PlayAction::Start => {
                let scene = match a.scene {
                    Some(s) => Some(
                        self.ask(move |ix| {
                            let s = if s.ends_with(".unity") { s } else { format!("{s}.unity") };
                            query::resolve(ix, &s)
                        })
                        .await?,
                    ),
                    None => None,
                };
                let (root, editor, graphics) = (self.root.clone(), self.editor().await?, a.graphics.unwrap_or(false));
                let job = self.jobs.start("starting the game", move |j| game::telling(&root, || {
                    if !theirs {
                        return game.start(j, &root, editor, scene, graphics);
                    }
                    j.note("stopping the user's game");
                    game.stop(&root, true, true)?;
                    let first = |s: String| format!("The game the user had started was stopped.\n{s}");
                    game.start(j, &root, editor, scene, graphics).map(first).map_err(first)
                }))?;
                Self::wait(job, 45).await
            }
            PlayAction::Stop => self.unity(move |root| game.stop(root, theirs, false)).await,
            PlayAction::CloseUnity => self.unity(move |root| game::telling(root, || game.close(root))).await,
            PlayAction::Status => self.unity(game::status).await,
            PlayAction::Resume => self.unity(game::resume).await,
        };
        Ok(said(done?))
    }

    #[tool(description = "Look at Unity's Game view, with its UI: once, in several screen sizes, or as a series that shows how something moves. Outside Play Mode it shows the open scene. With click, the rules of ui_action apply.")]
    async fn game_screenshot(&self, Parameters(a): Parameters<PictureArgs>) -> Asked {
        self.free()?;
        tokio::time::sleep(Duration::from_secs_f64(a.after_seconds.unwrap_or(0.0).clamp(0.0, 30.0))).await;
        if a.sizes.is_some() && a.frames.is_some() {
            return Err("Give sizes or frames, not both.".into());
        }
        if a.fps.is_some() && a.frames.is_none() {
            return Err("fps belongs to frames.".into());
        }
        if a.click.is_some() && a.frames.is_none() {
            return Err("click belongs to frames. For one picture after a click, use ui_action first.".into());
        }
        let (text, bytes) = match (a.sizes, a.frames) {
            (Some(s), _) => self.unity(move |root| game::sizes(root, &s)).await?,
            (_, Some(n)) => self.unity(move |root| game::film(root, n, a.seconds.unwrap_or(0.5), a.fps.map(|f| f.clamp(10, 120)), a.click)).await?,
            _ => self.unity(game::picture).await?,
        };
        use base64::Engine;
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        Ok(CallToolResult::success(vec![ContentBlock::text(text), ContentBlock::image(data, "image/jpeg")]).into())
    }

    #[tool(description = "Use the running game's UI: list what can be clicked, click, type into a field, scroll something into view, or measure an object and find out why it cannot be seen. In a game the user started, only when they agree, see ask_user. Never click something that buys, spends, sends, deletes or cannot be undone unless the user named that very action. A general request such as trying every button does not cover it: skip those, and ask the user about them at the end.")]
    async fn ui_action(&self, context: RequestContext<RoleServer>, RequestState(state): RequestState, InputResponses(replies): InputResponses, Parameters(a): Parameters<UiArgs>) -> Asked {
        self.free()?;
        let op = match a.action {
            UiAct::List => return Ok(said(self.unity(move |root| game::elements(root, a.target.as_deref())).await?)),
            UiAct::Measure => {
                let target = a.target.ok_or("measure needs a target, such as Panel/Icon.")?;
                let (text, causes) = self.unity(move |root| game::measure(root, &target)).await?;
                let stored = if causes.is_empty() { String::new() } else { self.ask(move |ix| Ok(query::behind(ix, &causes))).await? };
                return Ok(said(text + &stored));
            }
            UiAct::Click => "click",
            UiAct::Type => "type",
            UiAct::Reveal => "reveal",
        };
        if a.target.is_none() && (a.at.is_none() || op != "click") {
            return Err(format!("{op} needs a target. action=list shows what there is."));
        }
        if op == "type" && a.text.is_none() {
            return Err("type needs text.".into());
        }
        let at = a.at.filter(|_| a.target.is_none()).map(|[x, y]| (x, y));
        if a.ask_user == Some(true) {
            let now = self.unity(game::theirs).await?;
            if now.game && !now.shared {
                let question = "Use the game you are playing in Unity? The AI would click and type in it until that game ends.".to_string();
                if let Some(ask) = self.approved(Asker { context, state, replies }, "use the user's game".into(), question).await? {
                    return Ok(ask.into());
                }
            }
        }
        let theirs = a.ask_user.is_some();
        Ok(said(self.unity(move |root| game::act(root, op, a.target, a.text, at, theirs)).await?))
    }

    #[tool(description = "Wait until something is so in the running game, then go on at once: a button can be used, a loading screen is gone, a text appears, a scene is loaded. Better than guessing seconds. Tells what stands in the way when it takes too long. Only looks, so a game the user started may be waited for too.", annotations(read_only_hint = true))]
    async fn game_wait(&self, Parameters(a): Parameters<WaitArgs>) -> Reply {
        let until = match a.until {
            Until::Usable => "usable",
            Until::Shown => "shown",
            Until::Gone => "gone",
            Until::Text => "text",
            Until::Scene => "scene",
        };
        if a.target.trim().is_empty() {
            return Err("target says what to wait for, such as Panel/PlayButton.".into());
        }
        let (root, limit) = (self.root.clone(), Duration::from_secs(a.seconds.unwrap_or(60).clamp(1, 600)));
        let job = self.jobs.start("waiting for the game", move |j| game::wait(j, &root, until, a.target.trim(), limit))?;
        Self::wait(job, 45).await
    }

    #[tool(description = "Record where objects of the running game are and what they do in every frame, and compare two such runs: which frame differs first, and in what. For checking that a change to a fight or an animation leaves everything else as it was. Game time goes on by the same step in every frame meanwhile. Both runs have to begin in the same state: let code load the scene and call Record() when it is ready. Recordings are CSV files outside the project. With click or code, the rules of ui_action and run_csharp apply.")]
    async fn game_record(&self, context: RequestContext<RoleServer>, RequestState(state): RequestState, InputResponses(replies): InputResponses, Parameters(a): Parameters<RecordArgs>) -> Asked {
        let list = |l: Option<Vec<String>>| l.unwrap_or_default().iter().map(|s| s.trim().trim_matches('/').to_string()).filter(|s| !s.is_empty()).collect::<Vec<_>>();
        let (objects, values) = (list(a.objects), list(a.values));
        let name = a.name.unwrap_or("latest".into());
        let tolerance = a.tolerance.unwrap_or(0.001).max(0.0);
        if objects.len() > 20 || values.len() > 20 {
            return Err("At most 20 objects and 20 values can be recorded at once.".into());
        }
        if a.compare_to.as_ref() == Some(&name) {
            return Err(format!("{name} cannot be compared with itself. Give this recording another name."));
        }
        if objects.is_empty() {
            let old = a.compare_to.ok_or("Name objects to record, or give name and compare_to to compare two recordings.")?;
            if a.click.is_some() || a.code.is_some() || a.file.is_some() {
                return Err("Without objects nothing is recorded, so click, code and file have no use.".into());
            }
            let root = self.root.clone();
            let done = tokio::task::spawn_blocking(move || record::compare_saved(&root, &old, &name, tolerance)).await.map_err(|e| e.to_string())?;
            return Ok(said(done?));
        }
        if let Some(v) = values.iter().find(|v| !v.contains('.')) {
            return Err(format!("{v} names no member. Write Component.member, such as Health.current."));
        }
        self.free()?;
        let code = match self.set_off(Asker { context, state, replies }, a.click.is_some(), a.code, a.file, a.purpose, a.ask_user).await? {
            ControlFlow::Continue(code) => code,
            ControlFlow::Break(ask) => return Ok(ask.into()),
        };
        let plan = record::Plan {
            video: None,
            objects,
            values,
            click: a.click,
            code,
            frames: a.frames.unwrap_or(120).clamp(1, 3600),
            fps: a.fps.unwrap_or(30).clamp(10, 120),
            seed: a.seed,
            name,
        };
        let (root, editor) = (self.root.clone(), self.editor().await?);
        let against = a.compare_to.map(|c| (c, tolerance));
        let job = self.jobs.start(RECORDING, move |j| record::run(j, &root, editor, plan, against))?;
        Ok(said(Self::wait(job, 45).await?))
    }

    #[tool(description = "Make a video (MP4, without sound) of what the running game draws, for the user to watch; you cannot watch it, so use game_screenshot to see for yourself. Every frame of the game is in it, and it runs in game time, so it is smooth however slow the computer is and does not show stutter. The graphics card encodes it if ffmpeg is installed and that was found to work, otherwise Unity does; the result tells which. Nothing but the game is in the picture. Videos are kept outside the project. With click or code, the rules of ui_action and run_csharp apply.")]
    async fn game_video(&self, context: RequestContext<RoleServer>, RequestState(state): RequestState, InputResponses(replies): InputResponses, Parameters(a): Parameters<VideoArgs>) -> Asked {
        self.free()?;
        let code = match self.set_off(Asker { context, state, replies }, a.click.is_some(), a.code, a.file, a.purpose, a.ask_user).await? {
            ControlFlow::Continue(code) => code,
            ControlFlow::Break(ask) => return Ok(ask.into()),
        };
        let fps = a.fps.unwrap_or(30).clamp(10, 60);
        let plan = record::Plan {
            objects: vec![],
            values: vec![],
            click: a.click,
            code,
            // Besides the first.
            frames: ((a.seconds.unwrap_or(5.0).clamp(0.1, 60.0) * fps as f32).round() as u32).max(2) - 1,
            fps,
            seed: a.seed,
            name: a.name.unwrap_or("latest".into()),
            video: Some(a.longer_side.unwrap_or(960).clamp(320, 1920)),
        };
        let (root, editor) = (self.root.clone(), self.editor().await?);
        let job = self.jobs.start(RECORDING, move |j| record::run(j, &root, editor, plan, None))?;
        Ok(said(Self::wait(job, 45).await?))
    }

    #[tool(description = "Run C# inside the Unity editor, for what no other tool here does: look something up, create or change objects and assets, or inspect and drive the running game started with play_mode. Prefer the other tools where they fit. Opens Unity without a window if the project is closed. While the user has unsaved work or plays a game they started, it needs beside_user. The code can do anything on this computer, and change_undo puts back only files in Assets: keep to the project, never delete files, use the network or show dialogs unless the user asked for that. Scene changes are kept only if the code saves them (EditorSceneManager.SaveOpenScenes), assets with AssetDatabase.SaveAssets. Tells which project files changed.")]
    async fn run_csharp(&self, context: RequestContext<RoleServer>, RequestState(state): RequestState, InputResponses(replies): InputResponses, Parameters(a): Parameters<CodeArgs>) -> Asked {
        self.free()?;
        // Read again when the call is repeated with the user's answer, which is for
        // this very code.
        let (code, from) = self.code(a.code, a.file.as_ref())?;
        let beside = a.beside_user.unwrap_or(false);
        let now = if beside { self.unity(game::theirs).await? } else { game::Theirs::default() };
        let risky = if now.unsaved.is_empty() { vec![] } else { code::endangers(&code) };
        if !risky.is_empty() && !a.ask_user {
            return Err(format!("The user has unsaved work in {}, and this code calls {}, which can save or lose it. The code was not run. Leave those calls out (AssetDatabase.SaveAssetIfDirty saves a single asset), or set ask_user=true so that the user decides.", now.unsaved, risky.join(", ")));
        }
        if a.ask_user {
            let mut near = String::new();
            if now.game {
                near.push_str(" It runs in the game you are playing.");
            }
            if !now.unsaved.is_empty() {
                let what = if risky.is_empty() { "You have unsaved work, which stays as it is" } else { "THIS CAN SAVE OR LOSE your unsaved work" };
                near.push_str(&format!(" {what}: {}.", flat(&now.unsaved, 160)));
            }
            if let Some(ask) = self.may_run(Asker { context, state, replies }, &code, &from, &a.purpose, &near).await? {
                return Ok(ask.into());
            }
        }
        let (root, editor, graphics) = (self.root.clone(), self.editor().await?, a.graphics.unwrap_or(false));
        let seconds = a.seconds.unwrap_or(30).clamp(1, 600);
        let job = self.jobs.start(CODE, move |j| game::telling(&root, || code::run(j, &root, editor, &code, seconds, beside, graphics)))?;
        Ok(said(Self::wait(job, 45).await?))
    }

    #[tool(description = "See how a job is going, such as a compile, tests or waiting for the game, or get its result.", annotations(read_only_hint = true))]
    async fn job_status(&self, Parameters(a): Parameters<JobArgs>) -> Reply {
        Self::wait(self.jobs.get(a.job)?, a.wait_seconds.unwrap_or(20).min(50)).await
    }

    #[tool(description = "Stop a running job: a compile, tests, the start of the game, waiting for something in it, a recording, or C# code that waits. A Unity editor the user opened is never closed.")]
    async fn job_cancel(&self, Parameters(a): Parameters<CancelArgs>) -> Reply {
        let jobs = self.jobs.clone();
        tokio::task::spawn_blocking(move || jobs.cancel(a.job)).await.map_err(|e| e.to_string())?
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        let mut info = ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_instructions(format!(
            "Reads and tests the Unity project at {}, and changes stored values. Afterwards tell the user what was changed. When a change is refused, tell the user; never edit the asset file directly instead. It can also play the game: play_mode, then ui_action, game_wait, game_screenshot, game_record, game_video and console_log to check your work, and play_mode stop when done. run_csharp does in the editor what the other tools cannot.",
            self.root.display()
        ));
        info.server_info = Implementation::new("csunitymcp", env!("CARGO_PKG_VERSION"));
        info
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arg = std::env::args().nth(1).or_else(|| std::env::var("CSUNITYMCP_PROJECT").ok());
    let Some(arg) = arg else {
        eprintln!("usage: csunitymcp <path to a Unity project>");
        std::process::exit(2);
    };
    let root = std::path::absolute(&arg)?;
    if !root.join("Assets").is_dir() || !root.join("ProjectSettings").is_dir() {
        eprintln!("{} is not a Unity project: it needs Assets and ProjectSettings folders", root.display());
        std::process::exit(2);
    }
    unity::Bridge::new(&root).announce();
    let server = Server {
        index: Arc::new(Mutex::new(Index::new(root.clone()))),
        jobs: Arc::default(),
        game: Arc::default(),
        previews: Arc::default(),
        questions: Arc::default(),
        root,
        tool_router: Server::tool_router(),
    };
    // Build the index right away so the first question does not wait for it.
    let index = server.index.clone();
    std::thread::spawn(move || index.lock().unwrap_or_else(|e| e.into_inner()).refresh());
    server.serve(rmcp::transport::stdio()).await?.waiting().await?;
    // Reading stdin cannot be interrupted, so do not wait for it.
    std::process::exit(0);
}
