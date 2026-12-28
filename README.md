# CSUnityMCP

*[อ่านภาษาไทย](README.th.md)*

An MCP server that lets an AI assistant such as Claude Code work on Unity projects: read and edit prefabs and scenes, play the game and press its buttons, read the Console, run tests, and run C# code.
Reading and editing values does not need Unity to be open. The server is a single `.exe` for Windows.

## Installation
You need Windows, Unity 6 (tested with 6000.5), [git](https://git-scm.com/download/win), and Claude Code or another MCP client.

1. Add this line to `dependencies` in `Packages/manifest.json`, then switch to Unity and let it load the package:
   ```json
   "com.csunitymcp.testbridge": "https://github.com/chin13577/CSUnityMCP.git?path=/unity/com.csunitymcp.testbridge#v0.9.0",
   ```
2. In Unity, open `Window > CSUnityMCP` and click **Install server**.
3. Click **Copy MCP settings for this project** and paste the result into `.mcp.json` in the project folder.
   If that file already exists, add only the `csunitymcp` part to its `mcpServers`. Do not replace the whole file.
4. Start a new Claude Code session in the project folder and approve `csunitymcp`.
5. Type `/mcp`. `csunitymcp` should be listed as connected. Then try asking "Which objects are in the open scene?"

If you have another Unity MCP server, turn it off in `/mcp` so that the AI does not switch between them.

### Using it without affecting your team
Do not commit the changes to `Packages/manifest.json`, `Packages/packages-lock.json` and `.mcp.json`.
`.mcp.json` contains paths on your own computer, so it is best listed in `.gitignore`.

### Updating
Click **Check for updates** and then **Update to ...** in `Window > CSUnityMCP`, and start a new session.

### Uninstalling
Remove `csunitymcp` from `.mcp.json`, remove the `com.csunitymcp.testbridge` line from `Packages/manifest.json`, and delete the folder `%LOCALAPPDATA%\csunitymcp`.
(That folder also holds the `change_undo` history of all your projects, and in `unsaved` copies of work that was never saved. Look through those first.)

### Troubleshooting
- Unity cannot load the package: run `git --version` in a terminal. If git is not found, install it, then restart Unity Hub and Unity.
- Unity is not found: set the environment variable `CSUNITYMCP_EDITOR` to the path of `Unity.exe`.

## Tools
| Name | What it does |
|---|---|
| `asset_outline` | Shows the structure of a prefab or scene |
| `component_values` | Shows the values of a component, material or ScriptableObject. For an object in a nested prefab it also tells which file sets a value (`field`), and lists everything that a file overrides (`overrides`) |
| `find_objects` | Finds objects by name, component or script, including those that come from nested prefabs |
| `asset_links` | Shows where an asset is used, or what it uses |
| `broken_links` | Finds broken references |
| `odd_values` | Compares similar objects in a prefab or scene and lists values in which a few differ from most |
| `compile_check` | Checks that the code compiles, using dotnet |
| `run_tests` | Runs EditMode and PlayMode tests: all, some, or those of a class (`classes`). Reports how many passed, the details of those that failed, and files that were added, deleted or written meanwhile. It does not restore those, except for the `PerformanceTestRun...` files that Unity's performance test package deletes after every run |
| `change_preview` | Prepares a change to values in a prefab, scene, material or `.asset` and shows the lines that would change. Can also remove an override, so that the nested prefab's own value holds again (`drop_override`). Writes nothing |
| `change_apply` | Writes a prepared change |
| `change_undo` | Restores files changed by `change_apply` or `run_csharp` |
| `play_mode` | Starts or stops the game. Opens Unity without a window if the project is closed |
| `game_screenshot` | Takes a picture of the Game view, including the UI. Also in several screen sizes at once (`sizes`), or as a series that shows an animation (`frames`), on one sheet. The series can follow the time of the game instead of real time (`fps`) |
| `ui_action` | Lists what can be pressed and why other things cannot, clicks buttons, types into fields and scrolls lists. Measures the real size of UI objects, and tells why one cannot be seen and which stored value causes it |
| `game_wait` | Waits until a button can be pressed, something is shown or gone, a text appears, or a scene is loaded. If that takes too long, it tells what stands in the way |
| `game_record` | Records where objects of the running game are, their animation state and chosen values in every frame, and compares two such runs: which frame differs first, and in what |
| `game_video` | Makes a video (MP4) of the running game, without sound. Uses the graphics card if that works on this computer |
| `console_log` | Reads Console errors and messages with file and line, even after Unity was closed |
| `run_csharp` | Runs C# code in the Unity Editor, for work the other tools cannot do. Can wait for code that takes many frames, and take the code from a file |
| `job_status`, `job_cancel` | Shows or cancels a compile, a test run, starting the game, waiting for something in it, a recording, or C# code that has not started yet or that waits |

## Performance
Measured on 2026-12-24 with a real Unity 6 game: 2,007 prefabs (576 MB), 139 scenes and 12,339 `.meta` files. PC: AMD Ryzen 7 8700F 8-Core Processor, 32 GB RAM.

![Bar chart of the time Claude took for 8 tasks with and without CSUnityMCP. The numbers are in the table below.](docs/benchmark.svg)

### Eight tasks given to Claude, with and without CSUnityMCP
| Task | With CSUnityMCP | Without MCP | Faster |
|---|---|---|---|
| Find where a component is used | **14.5 s** | 137.6 s | 9.5 times |
| Find broken references | **35 s** | 344 s | 9.8 times |
| Add an object | **33 s** | 76 s | 2.3 times |
| Find and fix a dead button | **96 s** | 168 s | 1.8 times |
| Change a value in a nested prefab | 15 s | 16 s | about the same |
| Find a text in a prefab | 11 s | 12 s | about the same |
| Change a text in a scene | 15 s | 13 s | about the same |
| Read values in a nested prefab | 16 s | 12 s | 4 s slower |

Claude Sonnet 5.6. Every task was solved correctly both ways. The two searches and the two text tasks used a copy of the game above; the other four used a small test project.

- **Where it helps:** searching the whole project, and work that needs Unity itself, such as adding objects and playing the game. **Where it does not:** reading or changing one thing in one file, which Claude does about as fast alone.
- **How sure this is:** the first task is the median of 3 runs with 0.5.2. The others were run once each on 2026-12-23, with a version before 0.4.1, so take them as a rough picture: single runs can differ a lot.
- **First task in detail:** 118k input tokens instead of 332k (including cache), and 3 tool calls instead of 9.
- Claude Code sometimes consults a larger model by itself (its advisor), and that time is included. In the first task it did so in every run without MCP.

### The server itself
| | |
|---|---|
| Size | one 8.7 MB `.exe`, nothing else to install for reading and editing |
| Start | 0.04 s |
| First question, which indexes the project | 1.3 s, or 8 s when Windows has not read the files recently |
| Values of a component | 0.04 s |
| Find objects by component or name | 0.05 to 0.7 s, 1.5 s in the slowest case tried |
| All broken references in the project | 0.3 s |
| Structure of a scene with 2,496 objects | 0.5 s |
| Where a prefab is used | 0.6 s |
| Memory at start | 13 MB |
| Memory after indexing the project | 65 MB |
| Memory after many large searches in a row | about 450 MB, with peaks of 760 MB |

Times are the median of 5 calls, without the time the AI needs to think. None of this needs Unity to be open.

## Changing values
- Numbers, text, on/off, enums (as a number) and references can be changed. The rest of the file stays the same, byte for byte.
- Changes to objects inside a nested prefab are stored as overrides in the edited file. The source prefab is not touched.
- Removing an override changes the file in the same way as Revert in Unity. Only overrides of the edited file itself can be removed. Where it changes the length of a list, that goes back only together with the whole list.
- The preview, the question to you and the result name the project folder, so you can see which project is about to change.
- The AI decides whether to ask you before writing (`ask_user`). It does not ask when you gave a clear instruction or left the work to it. It asks when it has to guess or would go beyond what you asked for.
- Nothing is written if the file changed after the preview, or if that file has unsaved work in Unity. Scenes cannot be written in Play Mode; other files can.
- If Unity is open, it reloads the file. Ctrl+Z in Unity cannot undo the change; use `change_undo`. It keeps the last 200 changes, up to 50 MB per project.
- This tool cannot do the following; use `run_csharp` instead: add or remove objects, components and list items, set fields that were never saved to the file,
  change integer lists that come from a nested prefab, or set empty reference fields of unknown type.

## Playing the game
- The game connects to the server and uses the account that the project is set up with. Use a test account.
- It does not start while there is unsaved work. If a scene had no unsaved work and only loading changed scripts marked it as changed, it is loaded again from its file, and the result says so. This covers only script changes that this tool loads itself. It uses or stops a game that you started only if you clearly said so or agree when asked (`ask_user`). Permission to use it holds until that game ends. Stopping loses what is going on in it.
- The game keeps running while Unity is in the background or minimised, and your mouse is not used.
- A Unity that the server opened closes when the session ends. See [Unity without a window](#unity-without-a-window).
- Only things that receive uGUI events can be pressed. Dragging, holding, the keyboard and UI Toolkit are not supported yet.
- Why a UI object cannot be seen: the first cause found is named, such as switched off, faded out, without size, cut off, outside the screen, not drawn by the camera, an empty text, or covered by a solid picture.
  The value behind it is shown with the file that holds it, and with a note if the running game has changed it. It does not notice when 3D objects or pictures with transparent parts cover something, or where a canvas ends up that is drawn into a texture or by several cameras.
- `game_wait` only looks, so it also works in a game that you started yourself.

### Comparing two runs
`game_record` is for checking that a change to a fight or an animation left everything else as it was: record once before the change and once after it, with `compare_to`.
- While it records, game time goes on by the same step in every frame, however slow the computer is. `seed` makes `UnityEngine.Random` draw the same numbers.
- Both runs have to begin in the same state. If something already moves before the recording, it is somewhere else in every run. Let the code load the scene anew, wait until it is ready and call `Record()`: frames are counted from there, however long loading took.
- What depends on real time, on a server or on another source of random numbers can still differ between two runs without any change.
- Of each object it records the position, whether it is active, and the state of the first `Animator` on it or inside it. Anything else is named in `values`, such as `Health.current`.
- Recordings are CSV files in `%LOCALAPPDATA%\csunitymcp\recordings`. They stay until you delete them.

### Making a video
`game_video` films what the game draws, with the UI but without any other window, also while Unity is minimised.
- The graphics card encodes the video if [ffmpeg](https://ffmpeg.org) is installed and a short trial works. Otherwise the encoder that comes with Unity does it, and nothing has to be installed. The result tells which one it was, and why.
  This was tested with an NVIDIA card. Those of AMD and Intel are tried in the same way, but nobody has tested them yet.
- Every frame is in the video, and it runs in the time of the game. So it is smooth even if the computer is slow, and it does not show stutter.
- The default is made for speed: 960 pixels on the longer side, 30 frames per second. `longer_side` goes up to 1920 and `fps` up to 60.
- What is filmed is set off as in `game_record`: with a click, or with code that can call `Record()` where the video is to begin.
- Videos are in `%LOCALAPPDATA%\csunitymcp\recordings` as well.
- ffmpeg is looked for in the `PATH`. For another place, set the environment variable `CSUNITYMCP_FFMPEG` to the path of `ffmpeg.exe`.

## Unity without a window
If the project is closed, `play_mode`, `run_csharp` and `run_tests` open Unity without a window. Several sessions on one project share it.
- It starts without graphics to save memory. Everything works except `game_screenshot`, `game_video` and code or tests that draw. For those, `graphics=true` opens it with graphics, still without a window.
- It keeps one helper process for importing instead of several, so importing many files takes longer. Your own settings are not changed.
- It closes after 2 minutes without use, but never while a game, a test or code is running. It waits longer while a scene, a prefab or an asset that `run_csharp` changed is unsaved, see below. Of assets that scripts of the project changed without saving, it only keeps copies. The environment variable `CSUNITYMCP_IDLE_SECONDS` sets another time. Until it has closed you cannot open the project yourself; `play_mode` with `close_unity` closes it at once and keeps copies of anything unsaved.
- If something is unsaved in it, it waits 10 minutes without use for that to be saved, also after the session has ended (`CSUNITYMCP_UNSAVED_SECONDS` sets another time). Then it puts copies in `%LOCALAPPDATA%\csunitymcp\unsaved`, leaves the project as it was, and closes. The next use tells where they are, and so does Unity's Console if you open the project first. If something cannot be copied, it stays open and tries again later.
- The copies stay until you delete them. Of an object that Unity cannot save, for instance because a version control add-on prevents it, the values are kept as JSON.
- If it crashes, its scene backups are moved to the same folder before the project is opened again.
- Each project has its own, so two projects can have one each until the unused one closes.
- The game's screen is 1920x1080, or 1080x1920 for Android and iOS projects set to portrait. `sizes` of `game_screenshot` shows others.
- `CSUNITYMCP_WINDOW=1` opens Unity minimised instead, as before. That also happens if the package in the project is too old, or if it is not downloaded yet and its address names no version. Such a Unity stays open if you have started using its window or it has unsaved work.

Memory with a nearly empty project in Unity 6000.5, including the helper process. A real game takes more:

| Unity | Memory |
|---|---|
| Minimised window | 4.1 GB |
| Without a window, `graphics=true` | 2.3 GB |
| Without a window or graphics | 1.2 GB |

## Running C# code
- The code can do anything a program on your computer can do, also outside the project. **It is not sandboxed.**
- `change_undo` can restore files in `Assets` that the code changed, created, deleted or moved. It restores all of them or none.
  - It cannot restore files outside `Assets`, changes made while the game is running, anything beyond 50 MB, or existing files that git does not have (projects without git, or files in `.gitignore`). For files in `Assets`, the result says so.
- The AI decides whether to ask before running code (`ask_user`). To be asked every time, do not permanently allow `run_csharp` in Claude Code.
- While there is unsaved work or you are playing the game yourself, it runs only if you agree (`beside_user`). Code that could save or lose your unsaved work, such as `SaveAssets` or opening another scene, always asks you first.
  Only direct calls to such functions are recognised.
- An `.asset` that Unity marks as changed, but that still equals its file, does not count as unsaved work. This works for assets that `run_csharp` saved itself, and for classes without code that runs on loading, such as `OnEnable`. In all other cases the mark counts.
- When unsaved work holds the code back, the result names every file and which objects and components in it Unity marks as changed.
- If the server and the Unity package are of different versions, the result says so and tells what to do.
- Code that takes many frames can be waited for: use `await`, or return a `Task`, `UniTask`, `Awaitable` or `IEnumerator`. The result then has the value or the exception, and the Console messages until the end. It may load scenes meanwhile.
  Other calls that need Unity are refused until it has ended. Outside Play Mode, Unity's `Awaitable` and `EditorApplication.delayCall` stand still while Unity is in the background; `Task.Delay` and `UniTask.Delay` do not.
- It stops at a time limit (normally 30 seconds) or with `job_cancel`, except for code that is stuck inside Unity itself, such as a confirmation dialog.
  Code that awaits something is only really stopped if it passes on `Stop`, a `CancellationToken` that is there for this. Otherwise it may go on, and the result says so.
- With `file` the code is read from a file. If you are asked, your answer holds for the content at that moment.
- Scene changes that the code did not save are put back to what is in the file, and every run reports which files changed. After code that ran over several frames outside Play Mode nothing is put back, because you could work in Unity meanwhile; the result names what is unsaved.
- Only `public` classes can be used.

## The Unity package
The package is needed to play the game, take pictures, read the Console and run C# code, and to run tests or change values while the project is open in Unity.
It works only in the Editor. It does not save or discard your work, and it does not stop your game.

The window `Window > CSUnityMCP`:
- shows the connection and the version
- `Install server` puts the `.exe` in `%LOCALAPPDATA%\csunitymcp\bin`
- `Check for updates` and `Update to ...` update the package and the `.exe`. Sessions that are already open keep using the old one until they end
- `Copy MCP settings for this project` copies the settings for `.mcp.json`

## Limitations
- The contents of fbx, obj and psd files placed as prefabs cannot be read. The answer says so.
- `Library/PackageCache` is not read, so a missing asset may have been deleted or may be in a package. These are marked "unsure".
- `compile_check` uses the `.csproj` files that Unity generated, and warns about `.cs` files that are not in them yet.
- All temporary files are in `%LOCALAPPDATA%\csunitymcp`.

## Development
Use Rust 1.95 or later. `cargo build --release` creates `target\release\csunitymcp.exe`, and `cargo test` runs the tests.

### Releasing a new version
1. Set the same version in `Cargo.toml` and `unity/com.csunitymcp.testbridge/package.json`, and update it in the installation steps of `README.md` and `README.th.md`.
2. Run `pack.ps1`.
3. Commit, add the tag `vX.Y.Z`, and push both.

## License
[MIT](LICENSE). For the libraries inside the `.exe`, see [THIRD_PARTY_NOTICES.txt](unity/com.csunitymcp.testbridge/Server~/THIRD_PARTY_NOTICES.txt).
