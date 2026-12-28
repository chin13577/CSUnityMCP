using System;
using System.Collections.Generic;
using System.IO;
using UnityEditor;
using UnityEditor.SceneManagement;
using UnityEngine;
using UnityEngine.EventSystems;
using UnityEngine.SceneManagement;
using UnityEngine.UI;

namespace CSUnityMCP
{
    /// Starts and stops Play Mode, takes pictures of the Game view and uses the
    /// game's UI on request from csunitymcp. A game the user started is only
    /// looked at, and stopped only when the user has agreed to that.
    [InitializeOnLoad]
    static class GameControl
    {
        [Serializable] class Ask
        {
            public string id, op, scene, target, text;
            /// Version of the csunitymcp that asks; servers before 0.5.3 do not tell.
            public string server;
            /// The user agreed: to stop a game they started, to have it used, or to
            /// have code run beside their unsaved work.
            public bool theirs;
            /// A new game is to be started after this one.
            public bool again;
            public bool at;
            public float x, y, seconds;
            public int count, fps;
            public long timeMs;
        }

        [Serializable] class Element
        {
            public string path, kind, label, problem;
            /// It can be clicked, but not be seen: why.
            public string unseen;
        }

        [Serializable] class Answer
        {
            public string id, status, message, scene;
            public bool playing, paused, ours, shared, launched;
            /// What the user has not saved, in words.
            public string unsaved = "";
            public int width, height, lastLog;
            public float gameSeconds;
            public List<Element> elements = new List<Element>();
            public string how, text;
            public List<string> notes = new List<string>(), references = new List<string>(), causes = new List<string>();
        }

        // Kept in SessionState because statics are lost on a domain reload.
        const string AskKey = "CSUnityMCP.Ask";
        const string StepKey = "CSUnityMCP.AskStep";
        const string SinceKey = "CSUnityMCP.AskSince";
        const string OursKey = "CSUnityMCP.OurGame";
        const string SharedKey = "CSUnityMCP.SharedGame";
        const string StartSceneKey = "CSUnityMCP.StartSceneBefore";
        const string BackgroundKey = "CSUnityMCP.BackgroundBefore";
        const string ServedKey = "CSUnityMCP.Served";
        const string LooksKey = "CSUnityMCP.Looks";
        const string OwnersKey = "CSUnityMCP.Owners";
        const string AdoptedKey = "CSUnityMCP.Adopted";
        const string ShotKey = "CSUnityMCP.Shot";

        static double nextTick;
        static double nextLook;

        static GameControl()
        {
            if (Headless.Unused)
                return;
            EditorApplication.update += Tick;
            EditorApplication.playModeStateChanged += Changed;
        }

        internal static bool Working => Step != "";
        /// A request is loading changed files, and scripts with them.
        internal static bool Refreshing => Step == "refresh" || Step == "code prepare";
        /// How to go on while a game is running.
        internal static string HowToStop => Ours ? " play_mode stop ends it."
            : " The user started it: if they agree, play_mode stop with ask_user ends it.";

        static bool Ours => SessionState.GetBool(OursKey, false);
        /// The user started this game and agreed to have it used, until it ends.
        static bool Shared => SessionState.GetBool(SharedKey, false);
        static bool Playing => EditorApplication.isPlayingOrWillChangePlaymode;
        static bool Busy => EditorApplication.isCompiling || EditorApplication.isUpdating;
        static Ask Current => JsonUtility.FromJson<Ask>(SessionState.GetString(AskKey, "{}"));
        static double Waited => EditorApplication.timeSinceStartup - SessionState.GetFloat(SinceKey, 0);

        static string Step
        {
            get => SessionState.GetString(StepKey, "");
            set
            {
                SessionState.SetString(StepKey, value);
                SessionState.SetFloat(SinceKey, (float)EditorApplication.timeSinceStartup);
            }
        }

        static void Changed(PlayModeStateChange change)
        {
            if (!Ours && !Shared)
                return;
            if (change == PlayModeStateChange.EnteredPlayMode)
            {
                KeepRunning();
                // Without a screen nothing else holds it back, and it would take all of a processor.
                if (Headless.On && Application.targetFrameRate < 0)
                    Application.targetFrameRate = 60;
            }
            else if (change == PlayModeStateChange.ExitingPlayMode)
            {
                Application.runInBackground = SessionState.GetBool(BackgroundKey, true);
            }
            else if (change == PlayModeStateChange.EnteredEditMode)
            {
                SessionState.SetBool(OursKey, false);
                SessionState.SetBool(SharedKey, false);
                RestoreStartScene();
            }
        }

        /// Without this the game stands still while Unity is in the background.
        static void KeepRunning()
        {
            SessionState.SetBool(BackgroundKey, Application.runInBackground);
            Application.runInBackground = true;
        }

        static void RestoreStartScene()
        {
            var before = SessionState.GetString(StartSceneKey, "-");
            if (before == "-")
                return;
            EditorSceneManager.playModeStartScene = before == "" ? null : AssetDatabase.LoadAssetAtPath<SceneAsset>(before);
            SessionState.EraseString(StartSceneKey);
        }

        static void Tick()
        {
            if (!Headless.InFrame(Act))
                Act();
        }

        static void Act()
        {
            if (EditorApplication.timeSinceStartup < nextTick)
                return;
            nextTick = EditorApplication.timeSinceStartup + 0.1;
            try
            {
                CloseWhenAbandoned();
                if (Step != "")
                    Continue();
                else if (!Busy)
                    Begin();
            }
            catch (IOException)
            {
                // The other side is using the file; the next tick tries again.
            }
            catch (Exception e)
            {
                if (Step != "" || Current.id != null)
                    Reply("refused", "Unity reported a problem: " + e.Message);
            }
        }

        static void Begin()
        {
            var incoming = Path.Combine(TestBridge.Folder, "ask.json");
            if (!File.Exists(incoming))
                return;
            var taken = Path.Combine(TestBridge.Folder, "ask.taken");
            File.Delete(taken);
            // Moving fails when csunitymcp has withdrawn the request meanwhile.
            File.Move(incoming, taken);
            var json = File.ReadAllText(taken);
            File.Delete(taken);
            SessionState.SetString(AskKey, json);
            var ask = Current;
            if (DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() - ask.timeMs > 30000)
            {
                Reply("refused", "The request was too old.");
                return;
            }
            SessionState.SetBool(ServedKey, true);
            if (ask.op != "quit")
                Headless.Used();
            // Everyone who asks keeps this editor open; the id starts with their process id.
            var owners = SessionState.GetString(OwnersKey, "");
            var owner = ask.id.Split('-')[0];
            if (Array.IndexOf(owners.Split(','), owner) < 0)
                SessionState.SetString(OwnersKey, owners + "," + owner);
            if (ask.theirs && ask.op != "stop" && EditorApplication.isPlaying && !Ours && !Shared)
            {
                SessionState.SetBool(SharedKey, true);
                KeepRunning();
            }
            switch (ask.op)
            {
                case "status":
                    Reply("done", "", null, 0, 0, a => a.unsaved = CodeRunner.UnsavedByUser());
                    break;
                case "play": StartPlay(); break;
                case "stop": StopPlay(); break;
                case "resume":
                    if (NotOurs())
                        return;
                    EditorApplication.isPaused = false;
                    Reply("done", "");
                    break;
                case "shot":
                    Headless.ShowGame();
                    DeleteShot();
                    ScreenCapture.CaptureScreenshot(ShotFile);
                    Step = "shot";
                    break;
                case "sizes":
                    var cannot = Pictures.StartSizes(ask.text);
                    if (cannot != null)
                        Reply("refused", cannot);
                    else
                        Step = "sizes";
                    break;
                case "film":
                    if (string.IsNullOrEmpty(ask.target) ? !Running() : NotOurs())
                        return;
                    cannot = EditorApplication.isPaused ? "The game is paused, so nothing moves." : Pictures.StartFilm(ask.count, ask.seconds, ask.fps,
                        string.IsNullOrEmpty(ask.target) ? (Func<string>)null : () => Use(new Ask { op = "click", target = ask.target }, out _));
                    if (cannot != null)
                        Reply("refused", cannot);
                    else
                        Step = "film";
                    break;
                case "record":
                    if (NotOurs())
                        return;
                    cannot = EditorApplication.isPaused ? "The game is paused, so nothing moves."
                        : Recorder.Start(ask.text, name => Use(new Ask { op = "click", target = name }, out _));
                    if (cannot != null)
                        Reply("refused", cannot);
                    else
                        Step = "record";
                    break;
                case "measure":
                    var causes = new List<string>();
                    var measured = Pictures.Measure(ask.target, causes, out cannot);
                    Reply(cannot == null ? "done" : "refused", cannot ?? "", null, 0, 0, a =>
                    {
                        a.text = measured;
                        a.causes = causes;
                    });
                    break;
                case "look":
                    // Asked again and again while csunitymcp waits. Only looks, so any game will do.
                    if (!Running())
                        return;
                    if (EditorApplication.isPaused)
                        Reply("refused", "The game is paused, so nothing changes. play_mode resume continues.");
                    else
                    {
                        var not = NotYet(ask.text, ask.target, out var there, out var place);
                        // The place tells the server whether it still moves.
                        Reply("done", place, null, 0, 0, a =>
                        {
                            a.how = not == null ? "yes" : "no";
                            a.text = not ?? there;
                        });
                    }
                    break;
                case "quit":
                    Quit();
                    break;
                case "ui":
                    // Only looks, so any game will do.
                    if (!Running())
                        return;
                    if (EditorApplication.isPaused)
                        Reply("refused", "The game is paused, so its UI does not react.");
                    else if (EventSystem.current == null)
                        Reply("refused", "This scene has no active EventSystem, so its UI does not react to clicks.");
                    else
                        Reply("done", "", Elements());
                    break;
                case "click": case "type": case "reveal":
                    if (NotOurs())
                        return;
                    var problem = Use(ask, out var remark);
                    Reply(problem == null ? "done" : "refused", problem ?? "", null, 0, 0, a => a.text = remark);
                    break;
                case "restore":
                    var refusal = (FileRestorer.OnlyAdds(ask.target) && !TestBridge.Testing ? null : CodeRunner.Obstacle(false, " Nothing was changed."))
                        ?? FileRestorer.Restore(ask.target);
                    Reply(refusal == null ? "done" : "refused", refusal ?? "");
                    break;
                case "code prepare":
                    var obstacle = CodeRunner.Obstacle(Ours || Shared, beside: ask.theirs);
                    if (obstacle != null)
                        Reply("refused", obstacle);
                    else
                    {
                        Step = "code prepare";
                        // The code should see scripts as they are on disk now.
                        if (!Playing)
                            AssetDatabase.Refresh();
                    }
                    break;
                case "code run":
                    obstacle = CodeRunner.Obstacle(Ours || Shared, beside: ask.theirs);
                    if (obstacle != null)
                    {
                        Reply("refused", obstacle);
                        break;
                    }
                    // Named first, so that an answer goes out whatever the code does.
                    Step = "code run";
                    CodeRunner.Start(ask.target, ask.seconds);
                    ReplyWhenEnded();
                    break;
                default: Reply("refused", $"This version of the package does not know \"{ask.op}\"."); break;
            }
        }

        static void Continue()
        {
            switch (Step)
            {
                case "refresh":
                    if (Busy || ScriptReload.Settling)
                        return;
                    ScriptReload.PutBackLate();
                    if (EditorUtility.scriptCompilationFailed)
                        Reply("refused", "The project does not compile, so the game was not started." + ScriptReload.Errors());
                    else if (!CannotPlay())
                        Enter();
                    break;
                case "code prepare":
                    if (Busy || ScriptReload.Settling)
                        return;
                    ScriptReload.PutBackLate();
                    if (EditorUtility.scriptCompilationFailed)
                        Reply("refused", "The project does not compile, so the code was not run." + ScriptReload.Errors());
                    else
                        Reply("done", "", null, 0, 0, a => a.references = CodeRunner.References());
                    break;
                case "code run":
                    if (CodeRunner.Running)
                        ReplyWhenEnded();
                    else
                        Reply("refused", "Unity reloaded its scripts before the code had answered. Check what it did before running it again.");
                    break;
                case "sizes":
                    string problem;
                    var done = true;
                    try
                    {
                        done = Pictures.Sizes(out problem);
                    }
                    finally
                    {
                        if (done)
                            Pictures.PutSizeBack();
                    }
                    if (done)
                        ReplyPictures(problem);
                    break;
                case "film":
                    if (Pictures.FilmDone(Current.seconds * (Current.fps > 0 ? 6 : 1), out problem))
                        ReplyPictures(problem);
                    break;
                case "record":
                    if (Recorder.Done(Waited, out problem, out var code, out var notes))
                        Reply(problem == null ? "done" : "refused", problem ?? "", null, 0, 0, a =>
                        {
                            a.width = Recorder.Frames;
                            a.how = code?.how ?? "";
                            a.text = code?.text ?? "";
                            a.notes = new List<string>(notes);
                            if (code != null)
                                a.notes.AddRange(code.notes);
                        });
                    break;
                case "enter":
                    if (EditorApplication.isPlaying && (EditorApplication.isPaused || Time.frameCount > 5 && Waited > 1))
                        Reply("done", "");
                    else if (!Playing && Waited > 5)
                    {
                        SessionState.SetBool(OursKey, false);
                        RestoreStartScene();
                        Reply("refused", "Unity did not stay in Play Mode. console_log may show why.");
                    }
                    break;
                case "leave":
                    if (!Playing && !Busy && Waited > 1)
                        Reply("done", "");
                    break;
                case "shot": case "shot again":
                    if (FinishShot())
                        return;
                    if (!EditorApplication.isPlaying)
                    {
                        EditorApplication.QueuePlayerLoopUpdate();
                        UnityEditorInternal.InternalEditorUtility.RepaintAllViews();
                    }
                    if (Step == "shot" && Waited > 3)
                    {
                        // The Game view is probably closed or behind another tab.
                        Pictures.ShowGame();
                        ScreenCapture.CaptureScreenshot(ShotFile);
                        Step = "shot again";
                    }
                    else if (Step == "shot again" && Waited > 8)
                        Reply("refused", EditorApplication.isPaused
                            ? "The game is paused, and Unity does not draw a new picture then."
                            : "Unity did not deliver a picture of the Game view.");
                    break;
            }
        }

        /// Code can go on over many frames; then this is asked again.
        static void ReplyWhenEnded()
        {
            var outcome = CodeRunner.Ended(Path.Combine(Path.GetDirectoryName(Current.target), "cancel"));
            if (outcome != null)
                Reply("done", "", null, 0, 0, a =>
                {
                    a.how = outcome.how;
                    a.text = outcome.text;
                    a.notes = outcome.notes;
                });
        }

        static void ReplyPictures(string problem)
        {
            var files = Pictures.Finish(out var count);
            // Positions on a sheet mean nothing to a click.
            SessionState.EraseVector3(ShotKey);
            Reply(problem == null ? "done" : "refused", problem ?? "", null, 0, 0, a =>
            {
                a.text = count.ToString();
                a.notes = files;
            });
        }

        // ---- Play Mode

        static bool Running()
        {
            if (!EditorApplication.isPlaying)
                Reply("refused", "The game is not running. Start it with play_mode first.");
            return EditorApplication.isPlaying;
        }

        static bool NotOurs()
        {
            if (!Running())
                return true;
            if (!Ours && !Shared)
                Reply("refused", "The user started this game, so it was left alone. If they agree, the same call with ask_user uses it. Pictures, console messages and the list of its UI are available without that.");
            else
                return false;
            return true;
        }

        static bool CannotPlay()
        {
            var unsaved = TestBridge.Unsaved();
            if (Playing)
                Reply("refused", Ours ? "The game is already running." : "The game is already running and was left alone." + HowToStop + " play_mode start with ask_user also starts a new one.");
            else if (TestBridge.Testing)
                Reply("refused", "Unity is running tests for csunitymcp.");
            else if (unsaved.Length > 0)
                Reply("refused", "Unity has unsaved work in " + string.Join(", ", unsaved) + ". The game was not started and nothing was saved or discarded.");
            else
                return false;
            return true;
        }

        static void StartPlay()
        {
            var scene = Current.scene;
            if (CannotPlay())
                return;
            if (!string.IsNullOrEmpty(scene) && AssetDatabase.LoadAssetAtPath<SceneAsset>(scene) == null)
            {
                Reply("refused", $"Unity has no scene {scene}.");
                return;
            }
            Step = "refresh";
            // Pick up files edited outside Unity; otherwise the old game is played.
            AssetDatabase.Refresh();
        }

        static void Enter()
        {
            var scene = Current.scene;
            if (!string.IsNullOrEmpty(scene))
            {
                // Plays that scene without closing the ones that are open.
                var before = EditorSceneManager.playModeStartScene;
                SessionState.SetString(StartSceneKey, before == null ? "" : AssetDatabase.GetAssetPath(before));
                EditorSceneManager.playModeStartScene = AssetDatabase.LoadAssetAtPath<SceneAsset>(scene);
            }
            SessionState.SetBool(OursKey, true);
            Step = "enter";
            Headless.ShowGame();
            EditorApplication.EnterPlaymode();
        }

        static void StopPlay()
        {
            if (!Playing)
                Reply("done", "The game was not running.");
            else if (!Ours && !Current.theirs)
                Reply("refused", "The game was not stopped." + HowToStop);
            else if (Current.again && TestBridge.Unsaved() is var unsaved && unsaved.Length > 0)
                Reply("refused", "Unity has unsaved work in " + string.Join(", ", unsaved)
                    + ", so no new game could be started. The running one was left alone, and nothing was saved or discarded.");
            else
            {
                Step = "leave";
                EditorApplication.ExitPlaymode();
            }
        }

        // ---- An editor that csunitymcp opened by itself

        static int Launcher()
        {
            return int.TryParse(Headless.Argument("-csunitymcpServer"), out var pid) ? pid : 0;
        }

        /// The user has come to this window, so it is theirs from now on.
        static bool Adopted => SessionState.GetBool(AdoptedKey, false);

        static void CloseWhenAbandoned()
        {
            if (Launcher() == 0 || Adopted || EditorApplication.timeSinceStartup < nextLook)
                return;
            nextLook = EditorApplication.timeSinceStartup + 2;
            // It was opened minimised, so an open window means that someone wants to use it.
            // The window can show for a moment while Unity starts, so one look is not enough.
            var looks = SessionState.GetBool(ServedKey, false) && WindowOpen() ? SessionState.GetInt(LooksKey, 0) + 1 : 0;
            SessionState.SetInt(LooksKey, looks);
            if (looks >= 2)
            {
                SessionState.SetBool(AdoptedKey, true);
                return;
            }
            if (Owned())
            {
                Headless.NotGivenUp();
                return;
            }
            if (Playing && Ours)
                EditorApplication.ExitPlaymode();
            else if (!Playing && !Busy && !TestBridge.Testing && !TestBridge.Waiting())
            {
                var worth = CodeRunner.WorthWaiting().Count > 0;
                if (worth ? Headless.GivenUp() : Leftovers.Keep())
                {
                    Headless.SayClosing();
                    EditorApplication.Exit(0);
                }
                // Each look goes through everything that is loaded, and each try writes files.
                else
                    nextLook += worth ? 8 : 60;
            }
        }

        /// Whether a csunitymcp that uses this editor is still there.
        static bool Owned()
        {
            if (Alive(Launcher()))
                return true;
            foreach (var owner in SessionState.GetString(OwnersKey, "").Split(','))
                if (int.TryParse(owner, out var pid) && Alive(pid))
                    return true;
            return false;
        }

        delegate bool WindowCallback(IntPtr window, IntPtr extra);

        [System.Runtime.InteropServices.DllImport("user32.dll")]
        static extern bool EnumWindows(WindowCallback callback, IntPtr extra);

        [System.Runtime.InteropServices.DllImport("user32.dll")]
        static extern uint GetWindowThreadProcessId(IntPtr window, out int process);

        [System.Runtime.InteropServices.DllImport("user32.dll")]
        static extern bool IsWindowVisible(IntPtr window);

        [System.Runtime.InteropServices.DllImport("user32.dll")]
        static extern bool IsIconic(IntPtr window);

        [System.Runtime.InteropServices.DllImport("user32.dll")]
        static extern int GetWindowLongW(IntPtr window, int index);

        /// Whether one of this editor's windows that can be minimised is not.
        static bool WindowOpen()
        {
            const int style = -16, minimizeBox = 0x20000;
            int own;
            using (var process = System.Diagnostics.Process.GetCurrentProcess())
                own = process.Id;
            var open = false;
            EnumWindows((window, _) =>
            {
                GetWindowThreadProcessId(window, out var owner);
                open |= owner == own && IsWindowVisible(window) && !IsIconic(window) && (GetWindowLongW(window, style) & minimizeBox) != 0;
                return !open;
            }, IntPtr.Zero);
            return open;
        }

        static bool Alive(int pid)
        {
            try
            {
                using (var process = System.Diagnostics.Process.GetProcessById(pid))
                    return !process.HasExited;
            }
            catch (Exception e) when (e is ArgumentException || e is InvalidOperationException)
            {
                return false;
            }
        }

        static void Quit()
        {
            if (Launcher() == 0 || Adopted)
                Reply("refused", "The user is using this Unity window, so it was left open.");
            else if (Playing)
                Reply("refused", "Stop the game first.");
            // Another session can be using it too.
            else if (TestBridge.Testing || TestBridge.Waiting())
                Reply("refused", "Unity is running tests or another request for csunitymcp, so it was left open. Try again when that is done.");
            // Nobody can save it by hand without a window, so there copies have to do. When only
            // another Unity is to take its place, nobody waits for the project.
            else if ((!Headless.On || Current.again) && CodeRunner.WorthWaiting() is var unsaved && unsaved.Count > 0)
                Reply("refused", "Unity has unsaved work in " + CodeRunner.Listed(unsaved) + ", so it was left open."
                    + (Headless.On ? " Save it with run_csharp first. Or play_mode close_unity closes it and keeps copies outside the project." : ""));
            else if (!Leftovers.Keep())
                Reply("refused", "Unity has unsaved work that could not be copied, so it was left open. console_log tells more.");
            else
            {
                Headless.SayClosing();
                Reply("done", "");
                EditorApplication.Exit(0);
            }
        }

        // ---- Pictures

        static string ShotFile => Path.Combine(TestBridge.Folder, "shot.png");

        static void DeleteShot()
        {
            File.Delete(ShotFile);
            File.Delete(Path.ChangeExtension(ShotFile, ".jpg"));
        }

        static bool FinishShot()
        {
            if (!File.Exists(ShotFile))
                return false;
            var full = new Texture2D(2, 2);
            try
            {
                if (!full.LoadImage(File.ReadAllBytes(ShotFile)) || full.width < 16)
                    return false; // still being written
                const int Most = 1280;
                var scale = Mathf.Min(1f, (float)Most / Mathf.Max(full.width, full.height));
                int w = Mathf.RoundToInt(full.width * scale), h = Mathf.RoundToInt(full.height * scale);
                var small = full;
                if (scale < 1)
                {
                    var target = RenderTexture.GetTemporary(w, h, 0, RenderTextureFormat.ARGB32, RenderTextureReadWrite.sRGB);
                    var active = RenderTexture.active;
                    full.filterMode = FilterMode.Trilinear;
                    Graphics.Blit(full, target);
                    RenderTexture.active = target;
                    small = new Texture2D(w, h, TextureFormat.RGB24, false);
                    small.ReadPixels(new Rect(0, 0, w, h), 0, 0);
                    small.Apply();
                    RenderTexture.active = active;
                    RenderTexture.ReleaseTemporary(target);
                }
                File.WriteAllBytes(Path.ChangeExtension(ShotFile, ".jpg"), small.EncodeToJPG(90));
                if (small != full)
                    UnityEngine.Object.DestroyImmediate(small);
                // Later clicks give positions in this picture.
                SessionState.SetVector3(ShotKey, new Vector3(w, h, 0));
                Reply("done", "", null, full.width, full.height);
                return true;
            }
            finally
            {
                UnityEngine.Object.DestroyImmediate(full);
            }
        }

        // ---- UI

        internal static string PathOf(Transform t)
        {
            var path = t.name;
            for (var p = t.parent; p != null; p = p.parent)
                path = p.name + "/" + path;
            return path;
        }

        static string LabelOf(GameObject g)
        {
            foreach (var t in g.GetComponentsInChildren<TMPro.TMP_Text>())
                if (!string.IsNullOrWhiteSpace(t.text))
                    return t.text.Trim();
            foreach (var t in g.GetComponentsInChildren<Text>())
                if (!string.IsNullOrWhiteSpace(t.text))
                    return t.text.Trim();
            return "";
        }

        static List<GameObject> Clickable()
        {
            var seen = new HashSet<GameObject>();
            foreach (var m in UnityEngine.Object.FindObjectsByType<MonoBehaviour>(FindObjectsSortMode.None))
                if (m is IPointerClickHandler && m.isActiveAndEnabled)
                    seen.Add(m.gameObject);
            var all = new List<GameObject>(seen);
            all.Sort((a, b) => string.CompareOrdinal(PathOf(a.transform), PathOf(b.transform)));
            return all;
        }

        /// Paths, with #2, #3 added where several objects share one.
        static List<string> Names(List<GameObject> all)
        {
            var used = new Dictionary<string, int>();
            var names = new List<string>();
            foreach (var g in all)
            {
                var path = PathOf(g.transform);
                used.TryGetValue(path, out var n);
                used[path] = ++n;
                names.Add(n == 1 ? path : path + "#" + n);
            }
            return names;
        }

        static List<Element> Elements()
        {
            var all = Clickable();
            var names = Names(all);
            var list = new List<Element>();
            for (var i = 0; i < all.Count && list.Count < 300; i++)
            {
                var kind = "clickable";
                foreach (var m in all[i].GetComponents<MonoBehaviour>())
                    if (m is IPointerClickHandler)
                    {
                        kind = m.GetType().Name;
                        break;
                    }
                var problem = Obstacle(all[i], out var data);
                list.Add(new Element
                {
                    path = names[i], kind = kind, label = LabelOf(all[i]), problem = problem ?? "",
                    unseen = problem == null ? NotSeen(all[i], data)?.Tell(all[i].transform) ?? "" : "",
                });
            }
            return list;
        }

        static GameObject Find(string target, out string problem)
        {
            var all = Clickable();
            var names = Names(all);
            var i = names.IndexOf(target);
            problem = null;
            if (i >= 0)
                return all[i];
            var hits = new List<int>();
            for (i = 0; i < all.Count; i++)
                if (("/" + PathOf(all[i].transform)).EndsWith("/" + target) || LabelOf(all[i]) == target)
                    hits.Add(i);
            if (hits.Count == 1)
                return all[hits[0]];
            problem = hits.Count == 0
                ? $"Nothing clickable is called \"{target}\" right now. {Hidden(target)}ui_action with action=list shows what there is."
                : $"\"{target}\" fits several: " + string.Join(", ", hits.ConvertAll(h => names[h]).GetRange(0, Math.Min(hits.Count, 8)));
            return null;
        }

        /// What is known of an object that cannot be clicked, as one sentence.
        static string Hidden(string target)
        {
            if (string.IsNullOrEmpty(target))
                return "";
            foreach (var r in Pictures.Named(target))
                return Pictures.Unseen(r) is Pictures.Cause cause ? $"{PathOf(r)} is there, but {cause.Tell(r)}. " : $"{PathOf(r)} is there, but it does not react to clicks. ";
            return "";
        }

        /// Why something the server waits for is not so yet, or null and what was found.
        static string NotYet(string until, string target, out string there, out string place)
        {
            there = place = "";
            var lid = default(KeyValuePair<Graphic, Rect>);
            switch (until)
            {
                case "scene":
                    for (var i = 0; i < SceneManager.sceneCount; i++)
                    {
                        var s = SceneManager.GetSceneAt(i);
                        var name = target.EndsWith(".unity") ? target.Substring(0, target.Length - 6) : target;
                        if (s.isLoaded && (s.name == name || ("/" + s.path).EndsWith("/" + name + ".unity")))
                        {
                            there = s.path;
                            return null;
                        }
                    }
                    return $"no scene called \"{target}\" is loaded";
                case "usable":
                    if (EventSystem.current == null)
                        return "there is no active EventSystem, so no UI reacts to clicks";
                    var g = Find(target, out var problem);
                    if (g == null)
                        return problem;
                    there = PathOf(g.transform);
                    problem = Obstacle(g, out var data);
                    if (problem != null)
                        return $"{there} is {problem}";
                    // What is transparent by its colour may be meant to be, to take clicks unseen.
                    if (NotSeen(g, data) is Pictures.Cause fade && fade.faded)
                        return $"{there} cannot be seen yet: {fade.Tell(g.transform)}";
                    place = Place(g.transform, data.pointerCurrentRaycast.gameObject.GetComponent<Graphic>());
                    return null;
                case "text":
                    foreach (var t in UnityEngine.Object.FindObjectsByType<Graphic>(FindObjectsSortMode.None))
                    {
                        var words = t is TMPro.TMP_Text label ? label.text : t is Text plain ? plain.text : null;
                        if (string.IsNullOrEmpty(words))
                            continue;
                        if (words.IndexOf(target, StringComparison.OrdinalIgnoreCase) < 0)
                        {
                            // Without the tags for colour and such, as it is read.
                            words = t is TMPro.TMP_Text tagged && tagged.richText ? tagged.GetParsedText() : "";
                            if (words.IndexOf(target, StringComparison.OrdinalIgnoreCase) < 0)
                                continue;
                        }
                        var cause = Pictures.Hidden(t.rectTransform, ref lid);
                        if (cause != null)
                        {
                            there = $"{PathOf(t.transform)} has this text, but {cause.Tell(t.transform)}";
                            continue;
                        }
                        there = $"{PathOf(t.transform)}: {words.Trim()}";
                        return null;
                    }
                    return there != "" ? there : $"no text with \"{target}\" is on the screen";
                case "shown": case "gone":
                    var why = $"there is no UI object called \"{target}\"";
                    var parts = 0;
                    foreach (var r in Pictures.Named(target))
                    {
                        if (parts == 0)
                            why = $"{PathOf(r)} is there, but neither it nor anything in it has a picture or text";
                        // An object that only holds others is seen when one of these is.
                        foreach (var part in r.GetComponentsInChildren<Graphic>(true))
                        {
                            var hidden = Pictures.Hidden(part.rectTransform, ref lid);
                            if (hidden == null)
                            {
                                there = PathOf(r);
                                place = Place(r, part);
                                return until == "shown" ? null : $"{PathOf(part.transform)} is still to be seen";
                            }
                            if (parts++ == 0)
                                why = $"{PathOf(part.transform)} is there, but {hidden.Tell(part.transform)}";
                        }
                    }
                    there = why;
                    return until == "gone" ? null : why;
                default: return $"this version of the package cannot wait for \"{until}\"";
            }
        }

        /// Where something is, how large, and how strongly drawn: what changes while
        /// it slides, pops or fades in.
        static string Place(Transform t, Graphic seen)
        {
            var at = Center(t.gameObject);
            var strength = seen == null ? 1 : seen.color.a * (seen.TryGetComponent(out CanvasRenderer skin) ? skin.GetAlpha() * skin.GetInheritedAlpha() : 1);
            return string.Join(" ", Array.ConvertAll(new[] { at.x, at.y, t.lossyScale.x, t.lossyScale.y, strength },
                f => f.ToString("R", System.Globalization.CultureInfo.InvariantCulture)));
        }

        static Vector2 Center(GameObject g)
        {
            var canvas = g.GetComponentInParent<Canvas>();
            if (g.transform is RectTransform r && canvas != null)
            {
                var root = canvas.rootCanvas;
                var camera = root.renderMode == RenderMode.ScreenSpaceOverlay ? null : root.worldCamera != null ? root.worldCamera : Camera.main;
                return RectTransformUtility.WorldToScreenPoint(camera, r.TransformPoint(r.rect.center));
            }
            return Camera.main == null ? new Vector2(-1, -1) : (Vector2)Camera.main.WorldToScreenPoint(g.transform.position);
        }

        static PointerEventData Point(Vector2 at)
        {
            var data = new PointerEventData(EventSystem.current)
            {
                position = at, pressPosition = at, button = PointerEventData.InputButton.Left, clickCount = 1, eligibleForClick = true,
            };
            var hits = new List<RaycastResult>();
            EventSystem.current.RaycastAll(data, hits);
            if (hits.Count > 0)
                data.pointerCurrentRaycast = data.pointerPressRaycast = hits[0];
            return data;
        }

        /// Why a player could not click this, or null.
        static string Obstacle(GameObject g, out PointerEventData data)
        {
            data = null;
            var selectable = g.GetComponent<Selectable>();
            if (selectable != null && !selectable.IsInteractable())
            {
                var by = selectable.interactable ? Group(g.transform, c => !c.interactable) : null;
                return by == null ? "switched off (not interactable)" : $"switched off by the CanvasGroup of {PathOf(by)} (not interactable)";
            }
            data = Point(Center(g));
            var hit = data.pointerCurrentRaycast.gameObject;
            if (hit != null && ExecuteEvents.GetEventHandler<IPointerClickHandler>(hit) == g)
                // Unity still finds the very centre of what has no area; a finger does not.
                return Unseen(hit) is Pictures.Cause cause && cause.flat && !Padded(hit) ? "not visible: " + cause.Tell(g.transform) : null;
            return Missed(g) ?? (hit == null ? "not to be hit at its centre; perhaps only an edge of it is in view" : "covered by " + PathOf(hit.transform));
        }

        static Pictures.Cause Unseen(GameObject g) => g.TryGetComponent(out Graphic graphic) ? Pictures.Unseen(graphic.rectTransform) : null;

        /// Why nothing can be seen of an object that takes a click, or null.
        static Pictures.Cause NotSeen(GameObject g, PointerEventData data)
        {
            var cause = Unseen(data.pointerCurrentRaycast.gameObject);
            if (cause != null)
                foreach (var part in g.GetComponentsInChildren<Graphic>())
                    if (Pictures.Unseen(part.rectTransform) == null)
                        return null; // such as the words on a button without a background
            return cause;
        }

        /// Takes clicks beyond its own edges, however small it is.
        static bool Padded(GameObject g)
        {
            if (!g.TryGetComponent(out Graphic graphic) || g.transform.lossyScale.x == 0 || g.transform.lossyScale.y == 0)
                return false;
            var edge = graphic.raycastPadding; // left, bottom, right, top; negative is outwards
            var size = graphic.rectTransform.rect.size;
            return size.x - edge.x - edge.z > 1 && size.y - edge.y - edge.w > 1;
        }

        /// The nearest object whose CanvasGroup says so for all that is in it.
        static Transform Group(Transform from, Predicate<CanvasGroup> says)
        {
            for (var t = from; t != null; t = t.parent)
            {
                if (!t.TryGetComponent(out CanvasGroup group) || !group.enabled)
                    continue;
                if (says(group))
                    return t;
                if (group.ignoreParentGroups)
                    break;
            }
            return null;
        }

        /// Why no click reaches an object, apart from others that lie over it; or null.
        static string Missed(GameObject g)
        {
            if (!(g.transform is RectTransform own) || g.GetComponentInParent<Canvas>() == null)
                return null;
            // Of the parts that take clicks, one that can be seen speaks for it.
            Graphic taker = null;
            Pictures.Cause cause = null;
            foreach (var part in g.GetComponentsInChildren<Graphic>())
            {
                if (!part.raycastTarget || ExecuteEvents.GetEventHandler<IPointerClickHandler>(part.gameObject) != g)
                    continue;
                var hidden = Pictures.Unseen(part.rectTransform);
                if (taker == null || hidden == null)
                    (taker, cause) = (part, hidden);
                if (hidden == null)
                    break;
            }
            if (taker == null)
                cause = Pictures.Unseen(own);
            if (cause != null)
                return "not visible: " + cause.Tell(own);
            if (taker == null)
                return "deaf to clicks: no picture or text in it has Raycast Target switched on";
            var group = Group(taker.transform, c => !c.blocksRaycasts);
            if (group != null)
                return $"deaf to clicks: the CanvasGroup of {PathOf(group)} lets them through (Blocks Raycasts is off)";
            var caster = taker.canvas.GetComponent<GraphicRaycaster>();
            return caster != null && caster.isActiveAndEnabled ? null : $"deaf to clicks: the canvas {PathOf(taker.canvas.transform)} has no active GraphicRaycaster";
        }

        /// Why it did not work, or null. `remark` tells what a player would not have seen.
        static string Use(Ask ask, out string remark)
        {
            remark = "";
            if (EditorApplication.isPaused)
                return "The game is paused, so its UI does not react.";
            if (EventSystem.current == null)
                return "This scene has no active EventSystem, so its UI does not react to clicks.";
            if (ask.op == "click" && ask.at)
            {
                var shot = SessionState.GetVector3(ShotKey, Vector3.zero);
                if (shot.x < 1)
                    return "Take a game_screenshot first; positions refer to the latest one.";
                var there = new Vector2(ask.x / shot.x * Screen.width, (1 - ask.y / shot.y) * Screen.height);
                var point = Point(there);
                var hit = point.pointerCurrentRaycast.gameObject;
                var handler = hit == null ? null : ExecuteEvents.GetEventHandler<IPointerClickHandler>(hit);
                if (handler == null)
                    return hit == null ? "There is nothing to click at that position." : $"{PathOf(hit.transform)} is at that position, and it does not react to clicks.";
                Click(hit, point);
                return null;
            }
            var g = Find(ask.target, out var problem);
            if (g == null)
                return problem;
            if (ask.op == "reveal")
                return Reveal(g);
            problem = Obstacle(g, out var data);
            if (problem != null)
                return $"{PathOf(g.transform)} was not used: {problem}.";
            if (NotSeen(g, data) is Pictures.Cause cause)
                remark = "It reacts, but a player cannot see it: " + cause.Tell(g.transform);
            if (ask.op == "click")
            {
                Click(data.pointerCurrentRaycast.gameObject, data);
                return null;
            }
            var tmp = g.GetComponent<TMPro.TMP_InputField>();
            if (tmp != null)
            {
                tmp.text = ask.text;
                tmp.onEndEdit.Invoke(tmp.text);
                return null;
            }
            var field = g.GetComponent<InputField>();
            if (field == null)
                return $"{PathOf(g.transform)} is not a text field.";
            field.text = ask.text;
            field.onEndEdit.Invoke(field.text);
            return null;
        }

        static void Click(GameObject hit, PointerEventData data)
        {
            data.pointerEnter = hit;
            data.rawPointerPress = hit;
            ExecuteEvents.ExecuteHierarchy(hit, data, ExecuteEvents.pointerEnterHandler);
            var pressed = ExecuteEvents.ExecuteHierarchy(hit, data, ExecuteEvents.pointerDownHandler);
            var clicked = ExecuteEvents.GetEventHandler<IPointerClickHandler>(hit);
            data.pointerPress = pressed != null ? pressed : clicked;
            data.pointerClick = clicked;
            if (pressed != null)
                ExecuteEvents.Execute(pressed, data, ExecuteEvents.pointerUpHandler);
            if (clicked != null)
                ExecuteEvents.Execute(clicked, data, ExecuteEvents.pointerClickHandler);
            if (hit != null)
                ExecuteEvents.ExecuteHierarchy(hit, data, ExecuteEvents.pointerExitHandler);
        }

        static string Reveal(GameObject g)
        {
            var scroll = g.GetComponentInParent<ScrollRect>();
            if (scroll == null || scroll.content == null)
                return $"{PathOf(g.transform)} is not in a scrolling list.";
            var view = scroll.viewport != null ? scroll.viewport : (RectTransform)scroll.transform;
            var r = (RectTransform)g.transform;
            Vector2 away = view.InverseTransformPoint(r.TransformPoint(r.rect.center));
            away -= view.rect.center;
            scroll.StopMovement();
            var position = scroll.content.anchoredPosition;
            scroll.content.anchoredPosition = position - new Vector2(scroll.horizontal ? away.x : 0, scroll.vertical ? away.y : 0);
            // Setting these keeps the list within its ends.
            if (scroll.vertical)
                scroll.verticalNormalizedPosition = Mathf.Clamp01(scroll.verticalNormalizedPosition);
            if (scroll.horizontal)
                scroll.horizontalNormalizedPosition = Mathf.Clamp01(scroll.horizontalNormalizedPosition);
            return null;
        }

        // ----

        /// What to do when the server and this package do not belong together, or null.
        static string OtherVersion(string server)
        {
            var package = Updater.Package?.version;
            if (package == null || server == package)
                return null;
            var known = Version.TryParse(server, out var theirs) & Version.TryParse(package, out var here);
            return "VERSIONS DIFFER: the running csunitymcp server is " + (string.IsNullOrEmpty(server) ? "older than 0.5.3" : server)
                + ", the package in Unity is " + package + ". Parameters named here may be missing. "
                + (known && theirs > here ? "Tell the user to update the package in Window > CSUnityMCP."
                    : "Tell the user to start a new session or reconnect this MCP server; if that does not help, to install the server in Window > CSUnityMCP.");
        }

        static void Reply(string status, string message, List<Element> elements = null, int width = 0, int height = 0, Action<Answer> more = null)
        {
            ConsoleRecorder.Save();
            var scenes = new List<string>();
            for (var i = 0; i < SceneManager.sceneCount; i++)
            {
                var s = SceneManager.GetSceneAt(i);
                scenes.Add(string.IsNullOrEmpty(s.path) ? "untitled" : s.path);
            }
            var answer = new Answer
            {
                id = Current.id, status = status, message = message, scene = string.Join(", ", scenes),
                playing = EditorApplication.isPlaying, paused = EditorApplication.isPaused, ours = Ours, shared = Shared,
                launched = Launcher() != 0 && !Adopted, lastLog = ConsoleRecorder.Last,
                gameSeconds = EditorApplication.isPlaying ? Time.realtimeSinceStartup : 0,
                width = width, height = height, elements = elements ?? new List<Element>(),
            };
            more?.Invoke(answer);
            if (status == "done" && (Current.op == "play" || Current.op == "code run") && ScriptReload.TakeNote() is string note)
                answer.notes.Add(note);
            var versions = OtherVersion(Current.server);
            if (versions != null && status == "refused")
                answer.message += "\n" + versions;
            else if (versions != null)
                answer.notes.Add(versions);
            for (var attempt = 0; ; attempt++)
            {
                try
                {
                    TestBridge.Write("answer.json", answer);
                    break;
                }
                catch (IOException) when (attempt < 20)
                {
                    System.Threading.Thread.Sleep(25);
                }
            }
            SessionState.EraseString(AskKey);
            Step = "";
        }
    }
}
