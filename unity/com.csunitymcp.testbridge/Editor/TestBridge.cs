using System;
using System.Collections.Generic;
using System.IO;
using System.Text;
using UnityEditor;
using UnityEditor.SceneManagement;
using UnityEditor.TestTools.TestRunner.Api;
using UnityEngine;
using UnityEngine.SceneManagement;

namespace CSUnityMCP
{
    /// Runs tests and replaces single files on request from csunitymcp. Requests and replies are files
    /// outside the project, so they survive the domain reloads tests cause.
    /// It never saves, discards or closes anything.
    [InitializeOnLoad]
    static class TestBridge
    {
        [Serializable] class Heartbeat
        {
            public int pid;
            public long timeMs;
            public bool playing;
            public bool compiling;
            public string[] unsaved;
            public bool canChangeFiles = true;
            public bool canPlay = true;
            public bool canRunCode = true;
            public bool canPickClasses = true;
            public bool canRecord = true;
            public bool canFilm = true;
            /// It has no window, and csunitymcp opened it.
            public bool windowless;
            /// It can draw. Without that it takes much less memory.
            public bool graphics;
            /// It ends within a moment and takes no more requests.
            public bool closing;
        }

        [Serializable] class Swap
        {
            public string id, path, before, after;
            public long timeMs;
        }

        [Serializable] class Swapped
        {
            public string id, status, message;
        }

        [Serializable] class Request
        {
            public string id;
            public bool playMode;
            public string[] tests;
            /// Regular expressions for full names, of single tests and of classes.
            public string[] groups;
            public string[] assemblies;
        }

        [Serializable] class TestLine
        {
            public string name, result, message, stack;
            public double seconds;
        }

        [Serializable] class Reply
        {
            public string id, status, message;
            public int finished;
            public List<TestLine> tests = new List<TestLine>();
        }

        // Kept in SessionState because statics are lost on a domain reload.
        const string StageKey = "CSUnityMCP.Stage";
        const string RequestKey = "CSUnityMCP.Request";
        const string RunKey = "CSUnityMCP.Run";
        const string StoppingKey = "CSUnityMCP.Stopping";
        const string FinishedKey = "CSUnityMCP.Finished";

        internal static readonly string Folder;
        static readonly int Pid = System.Diagnostics.Process.GetCurrentProcess().Id;
        static double nextTick;
        static double idleSince = -1;

        static TestBridge()
        {
            if (Headless.Unused)
                return;
            var root = Path.GetFullPath(Path.Combine(Application.dataPath, ".."));
            Folder = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "csunitymcp", "bridge", Key(root));
            Directory.CreateDirectory(Folder);
            // Tells csunitymcp whose scene backups are left if this Unity crashes.
            var mark = Path.Combine(Folder, "windowless");
            if (Headless.On)
            {
                File.WriteAllText(mark, "");
                // After a clean end there is nothing left to clear, and the next backups may be the user's.
                EditorApplication.quitting += () => File.Delete(mark);
            }
            else
            {
                File.Delete(mark);
                // Not now, because nothing listens to the Console yet.
                EditorApplication.update += Leftovers.Tell;
            }
            ScriptableObject.CreateInstance<TestRunnerApi>().RegisterCallbacks(new Listener());
            EditorApplication.update += Tick;
        }

        /// Must match project_key in csunitymcp.
        static string Key(string root)
        {
            var name = new StringBuilder();
            foreach (var c in root.Replace('\\', '/').TrimEnd('/').ToLowerInvariant())
                name.Append(c >= 'a' && c <= 'z' || c >= '0' && c <= '9' ? c : '_');
            return name.ToString();
        }

        internal static bool Testing => Stage != "";
        internal static bool Refreshing => Stage == "refresh";

        static string Stage
        {
            get => SessionState.GetString(StageKey, "");
            set => SessionState.SetString(StageKey, value);
        }

        static Request Current => JsonUtility.FromJson<Request>(SessionState.GetString(RequestKey, "{}"));

        static void Tick()
        {
            if (EditorApplication.timeSinceStartup < nextTick)
                return;
            nextTick = EditorApplication.timeSinceStartup + 0.5;
            try
            {
                Beat();
                Change();
                Work();
            }
            catch (IOException)
            {
                // The other side is reading the file; the next tick tries again.
            }
        }

        /// After Play Mode tests Unity closes its temporary scene and reopens the
        /// user's scenes, which takes a moment after Play Mode itself has ended.
        static bool Settled()
        {
            var quiet = !Busy && !EditorApplication.isPlayingOrWillChangePlaymode;
            for (var i = 0; i < SceneManager.sceneCount; i++)
                quiet &= !SceneManager.GetSceneAt(i).name.StartsWith("InitTestScene");
            var now = EditorApplication.timeSinceStartup;
            if (!quiet || idleSince < 0)
                idleSince = quiet ? now : -1;
            return quiet && now - idleSince >= (Current.playMode ? 2 : 0);
        }

        static string ResultsFile => Path.Combine(Folder, "results.json");

        static bool Busy => EditorApplication.isCompiling || EditorApplication.isUpdating;

        /// Whether a request is there that was not picked up yet.
        internal static bool Waiting() => File.Exists(Path.Combine(Folder, "ask.json")) || File.Exists(Path.Combine(Folder, "swap.json")) || File.Exists(Path.Combine(Folder, "request.json"));

        internal static void Beat()
        {
            Write("editor.json", new Heartbeat
            {
                pid = Pid,
                timeMs = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds(),
                playing = EditorApplication.isPlayingOrWillChangePlaymode,
                compiling = Busy,
                unsaved = Unsaved(),
                windowless = Headless.On,
                graphics = Headless.Graphics,
                closing = Headless.Closing,
            });
        }

        internal static string[] Unsaved()
        {
            var names = new List<string>();
            for (var i = 0; i < SceneManager.sceneCount; i++)
            {
                var scene = SceneManager.GetSceneAt(i);
                if (scene.isDirty)
                    names.Add(string.IsNullOrEmpty(scene.path) ? "an untitled scene" : scene.path);
            }
            var stage = PrefabStageUtility.GetCurrentPrefabStage();
            if (stage != null && stage.scene.isDirty)
                names.Add(stage.assetPath);
            return names.ToArray();
        }

        /// Replaces one file and loads it again within a single editor tick, so
        /// neither the user nor Unity can act on half of it.
        static void Change()
        {
            var incoming = Path.Combine(Folder, "swap.json");
            if (Busy || !File.Exists(incoming))
                return;
            var taken = Path.Combine(Folder, "swap.taken");
            File.Delete(taken);
            // Moving fails when csunitymcp has withdrawn the request meanwhile.
            File.Move(incoming, taken);
            var swap = JsonUtility.FromJson<Swap>(File.ReadAllText(taken));
            File.Delete(taken);
            Headless.Used();
            var written = false;
            string problem;
            try
            {
                problem = Replace(swap, ref written);
            }
            catch (Exception e)
            {
                problem = written
                    ? $"{swap.path} was written, but Unity could not load it again: {e.Message}"
                    : $"Unity could not write {swap.path}: {e.Message} Nothing was changed.";
            }
            var reply = new Swapped { id = swap.id, status = problem == null ? "done" : "refused", message = problem ?? "" };
            for (var attempt = 0; ; attempt++)
            {
                try
                {
                    Write("swapped.json", reply);
                    return;
                }
                catch (IOException) when (attempt < 20)
                {
                    System.Threading.Thread.Sleep(25);
                }
            }
        }

        /// Returns why nothing was done, or null.
        static string Replace(Swap swap, ref bool written)
        {
            const string Nothing = " Nothing was written.";
            if (DateTimeOffset.UtcNow.ToUnixTimeMilliseconds() - swap.timeMs > 30000)
                return "The request was too old." + Nothing;
            if (!swap.path.StartsWith("Assets/") || Array.IndexOf(swap.path.Split('/', '\\'), "..") >= 0)
                return "Only files in Assets can be changed." + Nothing;
            if (Stage != "")
                return "Unity is running tests for csunitymcp." + Nothing;

            var stage = PrefabStageUtility.GetCurrentPrefabStage();
            var isScene = swap.path.EndsWith(".unity", StringComparison.OrdinalIgnoreCase);
            var isOpen = false;
            if (EditorApplication.isPlaying != EditorApplication.isPlayingOrWillChangePlaymode)
                return "Unity is just starting or stopping the game. Try again in a moment." + Nothing;
            // Other files can be loaded again while the game runs.
            if (isScene && EditorApplication.isPlaying)
                return "Unity is in Play Mode, and a scene cannot be loaded again then. The game was not stopped." + Nothing + GameControl.HowToStop;
            if (isScene)
            {
                for (var i = 0; i < SceneManager.sceneCount; i++)
                    isOpen |= string.Equals(SceneManager.GetSceneAt(i).path, swap.path, StringComparison.OrdinalIgnoreCase);
                if (isOpen && SceneManager.sceneCount > 1)
                    return "This scene is open together with other scenes. Open it alone, or close it." + Nothing;
                if (isOpen && SceneManager.GetActiveScene().isDirty)
                    return $"Unity has unsaved work in {swap.path}. Save it or discard it first." + Nothing;
                if (isOpen && stage != null)
                    return "This scene is open behind Prefab Mode. Leave Prefab Mode first." + Nothing;
            }
            else
            {
                if (stage != null && stage.scene.isDirty && string.Equals(stage.assetPath, swap.path, StringComparison.OrdinalIgnoreCase))
                    return $"Unity has unsaved work in {swap.path}, which is open in Prefab Mode. Save it or discard it first." + Nothing;
                if (AssetDatabase.IsMainAssetAtPathLoaded(swap.path))
                    foreach (var asset in AssetDatabase.LoadAllAssetsAtPath(swap.path))
                        if (asset != null && EditorUtility.IsDirty(asset) && !CodeRunner.DrawnByFont(asset, swap.path))
                            return $"Unity has unsaved changes in {swap.path}. Save the project first." + Nothing;
            }

            var file = Path.GetFullPath(Path.Combine(Application.dataPath, "..", swap.path));
            if (!Same(File.ReadAllBytes(file), File.ReadAllBytes(swap.before)))
                return $"{swap.path} has changed since the preview." + Nothing;
            // A leading dot keeps Unity from importing it.
            var temp = Path.Combine(Path.GetDirectoryName(file), "." + Path.GetFileName(file) + ".csunitymcp.tmp");
            try
            {
                File.Copy(swap.after, temp, true);
                for (var attempt = 0; ; attempt++)
                {
                    try
                    {
                        File.Replace(temp, file, null);
                        break;
                    }
                    // Other programs, such as virus scanners, hold new files briefly.
                    catch (IOException) when (attempt < 20 && File.Exists(temp) && File.Exists(file))
                    {
                        System.Threading.Thread.Sleep(50);
                    }
                }
            }
            finally
            {
                File.Delete(temp);
            }
            written = true;
            AssetDatabase.ImportAsset(swap.path, ImportAssetOptions.ForceUpdate);
            if (isOpen)
                EditorSceneManager.OpenScene(swap.path);
            return null;
        }

        static bool Same(byte[] a, byte[] b)
        {
            if (a.Length != b.Length)
                return false;
            for (var i = 0; i < a.Length; i++)
                if (a[i] != b[i])
                    return false;
            return true;
        }

        static void Work()
        {
            var incoming = Path.Combine(Folder, "request.json");
            if (Stage == "" && !GameControl.Working && File.Exists(incoming))
            {
                var json = File.ReadAllText(incoming);
                File.Delete(incoming);
                SessionState.SetString(RequestKey, json);
                SessionState.SetInt(FinishedKey, 0);
                SessionState.SetBool(StoppingKey, false);
                idleSince = -1;
                Headless.Used();
                if (Refuse())
                    return;
                Stage = "refresh";
                Answer("progress", "");
                // Pick up scripts edited outside Unity; otherwise old code is tested.
                AssetDatabase.Refresh();
                return;
            }
            if (Stage == "refresh" && !Busy && !ScriptReload.Settling)
            {
                if (Cancelled())
                {
                    Finish("done", "cancelled", null);
                    return;
                }
                if (EditorUtility.scriptCompilationFailed)
                {
                    Finish("refused", "No tests were run: the project does not compile." + ScriptReload.Errors(), null);
                    return;
                }
                ScriptReload.PutBackLate();
                if (Refuse())
                    return;
                Stage = "run";
                if (Current.playMode)
                    Headless.ShowGame();
                var request = Current;
                var filter = new Filter { testMode = request.playMode ? TestMode.PlayMode : TestMode.EditMode };
                if (request.tests != null && request.tests.Length > 0)
                    filter.testNames = request.tests;
                if (request.groups != null && request.groups.Length > 0)
                    filter.groupNames = request.groups;
                if (request.assemblies != null && request.assemblies.Length > 0)
                    filter.assemblyNames = request.assemblies;
                var run = ScriptableObject.CreateInstance<TestRunnerApi>().Execute(new ExecutionSettings(filter));
                SessionState.SetString(RunKey, run);
            }
            else if (Stage == "run")
            {
                if (Cancelled())
                {
                    TestRunnerApi.CancelTestRun(SessionState.GetString(RunKey, ""));
                    File.Delete(Path.Combine(Folder, "cancel.txt"));
                    SessionState.SetBool(StoppingKey, true);
                }
                NoticeSilentEnd();
            }
            else if (Stage == "settle" && Settled())
            {
                Write("reply.json", JsonUtility.FromJson<Reply>(File.ReadAllText(ResultsFile)));
                Stage = "";
            }
        }

        /// Unity does not always report the end of a run that was cancelled, or
        /// whose Play Mode was stopped by hand. Without this the bridge would
        /// wait for that report forever.
        static void NoticeSilentEnd()
        {
            var stopping = SessionState.GetBool(StoppingKey, false);
            var idle = !Busy && !EditorApplication.isPlayingOrWillChangePlaymode;
            if (!idle || !stopping && !Current.playMode)
            {
                idleSince = -1;
                return;
            }
            var now = EditorApplication.timeSinceStartup;
            if (idleSince < 0)
                idleSince = now;
            if (now - idleSince < (stopping ? 3 : 30))
                return;
            if (stopping)
                Finish("done", "cancelled", null);
            else
                Finish("refused", "The run ended without results. Play Mode may have been stopped by hand.", null);
        }

        static bool Cancelled()
        {
            var file = Path.Combine(Folder, "cancel.txt");
            return File.Exists(file) && File.ReadAllText(file) == Current.id;
        }

        static bool Refuse()
        {
            if (EditorApplication.isPlayingOrWillChangePlaymode)
            {
                Finish("refused", "Unity is in Play Mode. No tests were run and the game was not stopped." + GameControl.HowToStop, null);
                return true;
            }
            var unsaved = Unsaved();
            if (unsaved.Length == 0)
                return false;
            Finish("refused", "Unity has unsaved work in " + string.Join(", ", unsaved) + ". No tests were run and nothing was saved or discarded.", null);
            return true;
        }

        static void Finish(string status, string message, List<TestLine> tests)
        {
            Answer(status, message, tests);
            Stage = "";
        }

        static void Answer(string status, string message, List<TestLine> tests = null)
        {
            Write("reply.json", new Reply
            {
                id = Current.id,
                status = status,
                message = message,
                finished = SessionState.GetInt(FinishedKey, 0),
                tests = tests ?? new List<TestLine>(),
            });
        }

        internal static void Write(string name, object data)
        {
            var path = Path.Combine(Folder, name);
            var temp = path + ".tmp";
            File.WriteAllText(temp, JsonUtility.ToJson(data));
            if (File.Exists(path))
                File.Replace(temp, path, null);
            else
                File.Move(temp, path);
        }

        class Listener : IErrorCallbacks
        {
            public void RunStarted(ITestAdaptor tests) { }
            public void TestStarted(ITestAdaptor test) { }

            public void OnError(string message)
            {
                if (Stage == "run")
                    Finish("refused", "Unity could not run the tests: " + message, null);
            }

            public void TestFinished(ITestResultAdaptor result)
            {
                if (Stage != "run" || result.Test.IsSuite)
                    return;
                SessionState.SetInt(FinishedKey, SessionState.GetInt(FinishedKey, 0) + 1);
                try { Answer("progress", ""); }
                catch (IOException) { }
            }

            public void RunFinished(ITestResultAdaptor result)
            {
                // Runs the user starts in the Test Runner window are not ours.
                if (Stage != "run")
                    return;
                var lines = new List<TestLine>();
                Collect(result, lines);
                for (var attempt = 0; ; attempt++)
                {
                    try
                    {
                        // Unity is still leaving Play Mode here, and drops changes
                        // made until it has. Work() replies once that is over.
                        Write("results.json", new Reply
                        {
                            id = Current.id, status = "done", message = ScriptReload.TakeNote() ?? "", finished = lines.Count, tests = lines,
                        });
                        Stage = "settle";
                        idleSince = -1;
                        return;
                    }
                    catch (IOException) when (attempt < 20)
                    {
                        System.Threading.Thread.Sleep(25);
                    }
                }
            }

            static void Collect(ITestResultAdaptor r, List<TestLine> lines)
            {
                if (r.HasChildren)
                {
                    foreach (var child in r.Children)
                        Collect(child, lines);
                    return;
                }
                if (r.Test.IsSuite)
                    return;
                lines.Add(new TestLine
                {
                    name = r.FullName,
                    result = r.TestStatus.ToString(),
                    message = r.Message ?? "",
                    stack = r.StackTrace ?? "",
                    seconds = r.Duration,
                });
            }
        }
    }
}
