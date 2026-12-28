using System;
using System.Collections;
using System.Collections.Generic;
using System.IO;
using System.Reflection;
using System.Text;
using System.Threading;
using UnityEditor;
using UnityEditor.SceneManagement;
using UnityEngine;
using UnityEngine.SceneManagement;

namespace CSUnityMCP
{
    /// Runs C# that csunitymcp has compiled outside the project. The code starts
    /// only when nothing is unsaved, so whatever is unsaved afterwards is its own,
    /// unless it went on over several frames in which the user could work too.
    static class CodeRunner
    {
        internal class Outcome
        {
            /// "returned", "threw", "stopped", or "left": nobody waits for it any more,
            /// but it may still go on.
            public string how, text = "";
            public List<string> notes = new List<string>();
        }

        const string LeftKey = "CSUnityMCP.LeftByCode";
        const int MostText = 20000;

        /// Files the compiler needs to know the types that are loaded here.
        internal static List<string> References()
        {
            var files = new List<string>();
            foreach (var a in AppDomain.CurrentDomain.GetAssemblies())
                if (!a.IsDynamic && !string.IsNullOrEmpty(a.Location) && File.Exists(a.Location))
                    files.Add(a.Location);
            return files;
        }

        /// Why code may not run now, or null.
        internal static string Obstacle(bool mayUseGame, string nothing = null, bool beside = false)
        {
            // Other callers have no way to go on beside the user.
            var hint = nothing == null ? " If the user agrees, run_csharp with beside_user=true runs it anyway." : "";
            nothing = nothing ?? " The code was not run.";
            if (TestBridge.Testing)
                return "Unity is running tests for csunitymcp." + nothing;
            if (EditorApplication.isPlayingOrWillChangePlaymode)
                return mayUseGame || beside ? null : "The game is running and was left alone." + nothing + GameControl.HowToStop + hint;
            if (beside)
                return null;
            var unsaved = InTheWay();
            return unsaved.Count == 0 ? null
                : "Unity has unsaved work in " + unsaved.Count + (unsaved.Count == 1 ? " file" : " files") + Kinds(unsaved) + "." + nothing
                    + " Nothing was saved or discarded." + hint + "\nMarked as changed; scripts that run in the editor can cause this too, not only the user:\n" + Detailed(unsaved);
        }

        /// What the user has not saved, in words; empty when there is nothing.
        internal static string UnsavedByUser()
        {
            var unsaved = InTheWay();
            return unsaved.Count == 0 ? "" : Listed(unsaved) + Kinds(unsaved);
        }

        /// Everything unsaved, except what earlier code left behind.
        static List<string> UsersWork()
        {
            var unsaved = new List<string>(TestBridge.Unsaved());
            var left = SessionState.GetString(LeftKey, "").Split('\n');
            foreach (var path in DirtyAssets())
                if (Array.IndexOf(left, path) < 0)
                    unsaved.Add(path);
            return unsaved;
        }

        /// Without a window no user can have changed an asset. Then it was a script of the
        /// project; plugins often do that whenever the game starts.
        static List<string> InTheWay() => Headless.On ? new List<string>(TestBridge.Unsaved()) : UsersWork();

        /// What someone could still want to save: scenes, prefabs, and assets that code from
        /// csunitymcp changed. Leftovers.Keep takes care of anything else.
        internal static List<string> WorthWaiting()
        {
            var unsaved = new List<string>(TestBridge.Unsaved());
            var left = SessionState.GetString(LeftKey, "");
            if (left != "")
                unsaved.AddRange(DirtyAssets().FindAll(a => Array.IndexOf(left.Split('\n'), a) >= 0));
            return unsaved;
        }

        /// The path in a name that DirtyAssets returned.
        internal static string AssetOf(string name, out bool settings)
        {
            settings = name.StartsWith(Settings);
            return settings ? name.Substring(Settings.Length) : name;
        }

        internal static string Listed(List<string> names) =>
            string.Join(", ", names.GetRange(0, Math.Min(8, names.Count))) + (names.Count > 8 ? $" and {names.Count - 8} more" : "");

        /// Every name on its own line, with the objects in it that are marked as changed.
        static string Detailed(List<string> names)
        {
            const int mostNames = 200, mostMarks = 5;
            var marks = new Dictionary<string, List<string>>();
            foreach (var (name, o) in Marked())
            {
                if (!marks.TryGetValue(name, out var list))
                    marks[name] = list = new List<string>();
                list.Add(Mark(o));
            }
            var text = new StringBuilder();
            foreach (var name in names.GetRange(0, Math.Min(mostNames, names.Count)))
            {
                text.Append("  ").Append(name);
                if (marks.TryGetValue(name, out var list))
                {
                    list.Sort(StringComparer.Ordinal);
                    text.Append(": ").Append(string.Join("; ", list.GetRange(0, Math.Min(mostMarks, list.Count))));
                    if (list.Count > mostMarks)
                        text.Append($"; and {list.Count - mostMarks} more");
                }
                text.Append('\n');
            }
            if (names.Count > mostNames)
                text.Append($"  and {names.Count - mostNames} more files\n");
            return text.ToString().TrimEnd();
        }

        /// Where in its file an object is and what it is, such as "Panel/Title (Image)".
        static string Mark(UnityEngine.Object o)
        {
            // Unity has no class of its own for the overrides of a nested prefab.
            if (o.GetType() == typeof(UnityEngine.Object))
                using (var stored = new SerializedObject(o))
                {
                    var source = AssetDatabase.GetAssetPath(stored.FindProperty("m_SourcePrefab")?.objectReferenceValue);
                    return string.IsNullOrEmpty(source) ? "an object without a class" : $"overrides of the nested prefab {source}";
                }
            var place = o is Component c ? c.transform : o is GameObject g ? g.transform : null;
            var path = o.name;
            if (place != null)
                for (place = place.parent; place != null; place = place.parent)
                    path = place.name + "/" + path;
            return $"{path} ({o.GetType().Name})";
        }

        const string Settings = "import settings of ";

        /// How many of each file type, such as " (2 .prefab, 1 .mat)".
        static string Kinds(List<string> names)
        {
            var counts = new SortedDictionary<string, int>(StringComparer.Ordinal);
            foreach (var name in names)
            {
                var kind = name.StartsWith(Settings) ? "import settings" : Path.GetExtension(name).ToLowerInvariant();
                if (kind == "")
                    kind = name.StartsWith("Assets/") || name.StartsWith("Packages/") ? "without extension" : "untitled scene";
                counts.TryGetValue(kind, out var n);
                counts[kind] = n + 1;
            }
            var parts = new List<string>();
            foreach (var kind in counts)
                parts.Add($"{kind.Value} {kind.Key}");
            return " (" + string.Join(", ", parts) + ")";
        }

        /// Assets and import settings with changes that Unity can still save.
        /// Without those that are marked as changed but equal their file.
        internal static List<string> DirtyAssets()
        {
            var names = new SortedSet<string>(StringComparer.Ordinal);
            foreach (var (name, _) in Marked())
                names.Add(name);
            names.RemoveWhere(OnDisk.Same);
            return new List<string>(names);
        }

        static IEnumerable<(string name, UnityEngine.Object o)> Marked()
        {
            var packages = new Dictionary<string, bool>();
            foreach (var o in Resources.FindObjectsOfTypeAll<UnityEngine.Object>())
                if (EditorUtility.IsPersistent(o) && EditorUtility.IsDirty(o))
                {
                    var path = AssetDatabase.GetAssetPath(o);
                    if (!path.StartsWith("Assets/") && !Editable(path, packages))
                        continue;
                    if (o is AssetImporter)
                        yield return (Settings + path, o);
                    else if (Savable(o, path))
                        yield return (path, o);
                }
        }

        /// Whether a file belongs to a package that is kept as plain files and can be changed.
        static bool Editable(string path, Dictionary<string, bool> known)
        {
            if (!path.StartsWith("Packages/"))
                return false;
            var end = path.IndexOf('/', "Packages/".Length);
            var package = end < 0 ? path : path.Substring(0, end);
            if (!known.TryGetValue(package, out var editable))
            {
                var source = UnityEditor.PackageManager.PackageInfo.FindForAssetPath(package)?.source;
                editable = source == UnityEditor.PackageManager.PackageSource.Embedded || source == UnityEditor.PackageManager.PackageSource.Local;
                known[package] = editable;
            }
            return editable;
        }

        /// Unity marks shaders as changed just from using them. It never writes
        /// those, or other imported files such as textures, models and scripts,
        /// so the mark means nothing there and saving does not clear it.
        static bool Savable(UnityEngine.Object o, string path) =>
            // Unity calls prefabs foreign too, but does save them.
            AssetDatabase.IsNativeAsset(o) && !DrawnByFont(o, path) || path.EndsWith(".prefab", StringComparison.OrdinalIgnoreCase);

        /// The picture in which a dynamic font draws each letter when it is first
        /// shown, in the game or in an open scene. It is drawn again when needed.
        internal static bool DrawnByFont(UnityEngine.Object o, string path)
        {
            if (!(o is Texture2D) || AssetDatabase.IsMainAsset(o))
                return false;
            var font = AssetDatabase.LoadMainAssetAtPath(path);
            if (font == null)
                return false;
            using (var stored = new SerializedObject(font))
            {
                // Both kinds of font asset, of TextMeshPro and of UI Toolkit, have it. 0 is static.
                var mode = stored.FindProperty("m_AtlasPopulationMode");
                return mode != null && mode.intValue != 0;
            }
        }

        // ---- Running it

        /// Code that was started and has not been answered for yet.
        class Run
        {
            public readonly Outcome outcome = new Outcome();
            public readonly CancellationTokenSource stop = new CancellationTokenSource();
            public Limit limit;
            /// It went on after the editor tick in which it was started.
            public bool later;
            /// Since when it has been asked to stop, or less than 0.
            public double stopping = -1;

            // What it waits for: a coroutine, or something that can be awaited.
            public readonly Stack<IEnumerator> open = new Stack<IEnumerator>();
            public IEnumerator steps;
            public GameObject host;
            public AsyncOperation loading;
            public object awaiter;

            // What was there before, outside Play Mode.
            public bool editing;
            public SceneSetup[] scenes;
            public List<string> users;
            public string[] openWork;
        }

        /// Interrupts the code when its time is up, but only while it is the code that
        /// runs. Between two of its steps there is nothing to interrupt.
        class Limit
        {
            readonly object gate = new object();
            readonly ManualResetEvent ended = new ManualResetEvent(false);
            bool inside;
            volatile bool passed;

            public Limit(float seconds)
            {
                var main = Thread.CurrentThread;
                new Thread(() =>
                {
                    if (ended.WaitOne(TimeSpan.FromSeconds(seconds)))
                        return;
                    lock (gate)
                    {
                        passed = true;
                        if (inside)
                            main.Abort();
                    }
                }) { IsBackground = true }.Start();
            }

            public bool Passed => passed;

            public bool Enter()
            {
                lock (gate)
                    return inside = !passed;
            }

            public void Leave()
            {
                lock (gate)
                    inside = false;
            }

            public void End() => ended.Set();
        }

        static Run run;

        internal static bool Running => run != null;

        internal static void Start(string file, float seconds, Action record = null)
        {
            var symbols = Path.ChangeExtension(file, ".pdb");
            var assembly = Assembly.Load(File.ReadAllBytes(file), File.Exists(symbols) ? File.ReadAllBytes(symbols) : null);
            var type = assembly.GetType("CodeFromAI");
            var entry = (Func<object>)Delegate.CreateDelegate(typeof(Func<object>), type.GetMethod("Run"));
            var editing = !EditorApplication.isPlaying;
            run = new Run
            {
                editing = editing, scenes = editing ? ScriptReload.OpenScenes() : null,
                users = editing ? UsersWork() : null, openWork = editing ? TestBridge.Unsaved() : null,
            };
            type.GetField("Stop")?.SetValue(null, run.stop.Token); // servers before 0.7 have none
            if (record != null)
                type.GetField("Record")?.SetValue(null, record);
            OnDisk.StartNoting();
            run.limit = new Limit(seconds);
            object result = null;
            if (Within(() => result = entry()))
                Take(result);
        }

        /// Runs a part of the code. False when it did not get to its end; then the
        /// outcome tells why.
        static bool Within(Action code)
        {
            var mine = run;
            if (!mine.limit.Enter())
            {
                mine.outcome.how = "stopped";
                return false;
            }
            try
            {
                code();
                mine.limit.Leave();
                return true;
            }
            catch (ThreadAbortException)
            {
                Thread.ResetAbort();
                mine.limit.Leave();
                mine.outcome.how = "stopped";
            }
            catch (Exception e)
            {
                mine.limit.Leave();
                // What was awaited is asked for its result by reflection, see Look.
                if (e is TargetInvocationException && e.InnerException != null)
                    e = e.InnerException;
                var asked = e is OperationCanceledException && mine.stop.IsCancellationRequested;
                mine.outcome.how = asked ? "stopped" : "threw";
                mine.outcome.text = asked ? "" : Trace(e);
            }
            return false;
        }

        /// Describes a result, or waits for it if it is something that ends later.
        static void Take(object result)
        {
            // Lists made with LINQ are both, and are results.
            if (result is IEnumerator code && !(result is IEnumerable))
                Walk(code);
            else if (result is AsyncOperation loading)
                run.loading = loading;
            else if (Within(() => run.awaiter = AwaiterOf(result)) && run.awaiter == null
                // Reading the result can run the code's own iterators.
                && Within(() => run.outcome.text = Describe(result)))
                run.outcome.how = "returned";
        }

        /// Whatever C# can await, such as UniTask, without knowing its type here.
        static object AwaiterOf(object value)
        {
            var awaiter = value == null || value is UnityEngine.Object ? null : value.GetType().GetMethod("GetAwaiter", Type.EmptyTypes)?.Invoke(value, null);
            return awaiter is System.Runtime.CompilerServices.INotifyCompletion ? awaiter : null;
        }

        static void Returned(string text)
        {
            run.outcome.how = "returned";
            run.outcome.text = text;
        }

        /// How the code ended, or null while it goes on. `cancelFile` is there once
        /// nobody wants to wait for it any more; `enough` says the same.
        internal static Outcome Ended(string cancelFile, bool enough = false)
        {
            var mine = run;
            if (mine.outcome.how == null)
                Look(enough || File.Exists(cancelFile));
            if (mine.outcome.how == null)
            {
                mine.later = true;
                return null;
            }
            run = null;
            mine.limit.End();
            EditorApplication.update -= Step;
            if (mine.host != null)
                UnityEngine.Object.Destroy(mine.host);
            OnDisk.KeepNotes();
            if (mine.editing)
                Tidy(mine);
            return mine.outcome;
        }

        static void Look(bool enough)
        {
            var outcome = run.outcome;
            var stop = run.limit.Passed || enough;
            if (!run.editing && !EditorApplication.isPlaying)
            {
                outcome.how = "left";
                outcome.text = "The game was stopped before the code had ended.";
                Cancel();
            }
            else if (run.steps != null)
            {
                if (stop)
                {
                    outcome.how = "stopped";
                    Dispose();
                }
                else if (!run.editing && run.host == null)
                {
                    outcome.how = "stopped";
                    outcome.text = "The game destroyed the object that its coroutine ran on, as if it were its own.";
                    Dispose();
                }
            }
            else if (run.loading != null ? run.loading.isDone : (bool)run.awaiter.GetType().GetProperty("IsCompleted").GetValue(run.awaiter))
            {
                var get = run.awaiter?.GetType().GetMethod("GetResult", Type.EmptyTypes);
                object result = null;
                if (get == null)
                    Returned("The operation is done.");
                else if (Within(() => result = get.Invoke(run.awaiter, null)))
                {
                    if (get.ReturnType == typeof(void))
                        Returned("It ended; it returns no value.");
                    else
                        Take(result);
                }
            }
            else if (stop && run.stopping < 0)
            {
                run.stopping = EditorApplication.timeSinceStartup;
                Cancel();
            }
            // Time for code that listens to Stop to end in order.
            else if (stop && EditorApplication.timeSinceStartup - run.stopping > 1.5)
                outcome.how = "left";
            if (outcome.how != null && outcome.how != "returned" && EditorApplication.isPaused)
                outcome.notes.Add("The game is paused, so nothing in it goes on.");
        }

        static void Cancel()
        {
            try
            {
                run.stop.Cancel();
            }
            catch (Exception e)
            {
                run.outcome.notes.Add("What the code does when it is stopped failed: " + e.Message);
            }
        }

        // ---- Coroutines

        static void Walk(IEnumerator code)
        {
            run.open.Push(code);
            run.steps = Steps();
            if (run.editing)
            {
                due = 0;
                loading = null;
                EditorApplication.update += Step;
                return;
            }
            // Only the game itself knows how to wait for the end of a frame and such.
            // It needs some component to do it on, which has to survive a new scene.
            run.host = new GameObject("csunitymcp code") { hideFlags = HideFlags.HideInHierarchy };
            UnityEngine.Object.DontDestroyOnLoad(run.host);
            run.host.AddComponent<UnityEngine.UI.LayoutElement>().StartCoroutine(run.steps);
        }

        /// The coroutine with all that it calls, so that a failure anywhere is noticed.
        static IEnumerator Steps()
        {
            var mine = run;
            while (mine.open.Count > 0)
            {
                if (run != mine || mine.outcome.how != null)
                    yield break;
                var top = mine.open.Peek();
                var more = false;
                object step = null;
                if (!Within(() => step = (more = top.MoveNext()) ? top.Current : null))
                {
                    Dispose();
                    yield break;
                }
                if (!more)
                    mine.open.Pop();
                else if (step is IEnumerator inner)
                    mine.open.Push(inner);
                else
                    yield return step;
            }
            Returned("The coroutine ended.");
        }

        /// Runs the finally blocks of a coroutine that does not get to its end.
        static void Dispose()
        {
            while (run.open.Count > 0)
            {
                try
                {
                    (run.open.Pop() as IDisposable)?.Dispose();
                }
                catch (Exception e)
                {
                    run.outcome.notes.Add("A finally block of the coroutine failed: " + e.Message);
                }
            }
        }

        static double due;
        static AsyncOperation loading;

        /// Outside Play Mode, every update of the editor is one frame.
        static void Step()
        {
            if (EditorApplication.timeSinceStartup < due || loading != null && !loading.isDone)
                return;
            if (!run.steps.MoveNext())
            {
                EditorApplication.update -= Step;
                return;
            }
            loading = run.steps.Current as AsyncOperation;
            due = run.steps.Current is WaitForSeconds
                ? EditorApplication.timeSinceStartup + (float)typeof(WaitForSeconds).GetField("m_Seconds", BindingFlags.Instance | BindingFlags.NonPublic).GetValue(run.steps.Current) : 0;
        }

        static string Trace(Exception e)
        {
            var text = new StringBuilder($"{e.GetType().Name}: {e.Message}\n");
            for (var inner = e.InnerException; inner != null; inner = inner.InnerException)
                text.Append($"because of {inner.GetType().Name}: {inner.Message}\n");
            foreach (var line in (e.StackTrace ?? "").Split('\n'))
            {
                if (line.Contains("CSUnityMCP.CodeRunner"))
                    break;
                if (line.Contains("System.Reflection.RuntimeMethodInfo"))
                    continue;
                text.Append(line.TrimEnd()).Append('\n');
            }
            return Cut(text.ToString());
        }

        static string Describe(object value)
        {
            if (value is string s)
                return Cut(s);
            if (!(value is IEnumerable list) || value is UnityEngine.Object)
                return One(value);
            var text = new StringBuilder();
            var n = 0;
            foreach (var item in list)
            {
                if (++n > 200 || text.Length > MostText)
                {
                    text.Append("... and more\n");
                    break;
                }
                text.Append(One(item)).Append('\n');
            }
            return Cut(n == 0 ? "an empty list" : text.ToString());
        }

        static string One(object value)
        {
            if (value is UnityEngine.Object o)
            {
                if (o == null)
                    return "null";
                var path = AssetDatabase.GetAssetPath(o);
                return $"{o.name} ({o.GetType().Name}{(path == "" ? "" : ", " + path)})";
            }
            return value == null ? "null" : Convert.ToString(value, System.Globalization.CultureInfo.InvariantCulture);
        }

        static string Cut(string s) => s.Length <= MostText ? s : s.Substring(0, MostText) + "\n... cut off";

        // ---- What the code left behind

        static void Tidy(Run run)
        {
            var (users, openWork, outcome) = (run.users, run.openWork, run.outcome);
            if (EditorApplication.isPlayingOrWillChangePlaymode)
            {
                EditorApplication.ExitPlaymode();
                outcome.notes.Add("The code tried to start the game. That was called off; use play_mode.");
            }
            if (run.later)
            {
                // The user could work in Unity while the code waited, and nobody can
                // tell whose changes these are.
                var now = new List<string>(TestBridge.Unsaved());
                now.AddRange(DirtyAssets());
                var saved = Headless.On ? new List<string>() : users.FindAll(u => !now.Contains(u));
                if (Headless.On)
                    SessionState.SetString(LeftKey, string.Join("\n", DirtyAssets().FindAll(a => !users.Contains(a))));
                if (saved.Count > 0)
                    outcome.notes.Add("TELL THE USER: their unsaved work in " + Listed(saved) + " is not unsaved any more. If they did not save it themselves, the code saved, closed or reloaded it.");
                now.RemoveAll(n => users.Contains(n) || Array.IndexOf(openWork, n) >= 0);
                if (now.Count > 0)
                    outcome.notes.Add("NOT SAVED to disk, by the code or by the user, who could work in Unity meanwhile: " + Listed(now) + Kinds(now)
                        + ". Nothing was put back. If it comes from the code, have it save that, or load the scene again.");
                AssetDatabase.Refresh();
                return;
            }
            var stage = PrefabStageUtility.GetCurrentPrefabStage();
            if (stage != null && Array.IndexOf(openWork, stage.assetPath) < 0 && ScriptReload.LoadStageAgain() is string path)
                outcome.notes.Add($"NOT KEPT: changes to {path} in Prefab Mode that the code did not save.");
            var unsaved = TestBridge.Unsaved();
            if (openWork.Length > 0)
            {
                // Loading anything again would lose the user's own work.
                outcome.notes.Add("The user has unsaved work in " + string.Join(", ", openWork)
                    + ", so nothing was loaded again. What the code changed in open scenes without saving is still there, unsaved: "
                    + (unsaved.Length == 0 ? "nothing" : string.Join(", ", unsaved)) + ".");
            }
            else if (unsaved.Length > 0 && run.scenes != null)
            {
                // Everything was saved before the code ran, within this same tick.
                ScriptReload.LoadScenesAgain(run.scenes);
                outcome.notes.Add("NOT KEPT: scene changes that the code did not save (" + string.Join(", ", unsaved)
                    + "). The scenes were loaded again as they are on disk. To keep changes, save in the same code: EditorSceneManager.SaveOpenScenes().");
            }
            else if (unsaved.Length > 0)
                outcome.notes.Add("Unsaved in Unity now: " + string.Join(", ", unsaved) + ".");
            var dirty = DirtyAssets();
            var gone = users.FindAll(u => !dirty.Contains(u) && Array.IndexOf(unsaved, u) < 0);
            if (gone.Count > 0 && !Headless.On)
                outcome.notes.Add("TELL THE USER: their unsaved work in " + Listed(gone) + " is not unsaved any more. The code saved it, or closed or reloaded it.");
            var assets = dirty.FindAll(a => !users.Contains(a));
            SessionState.SetString(LeftKey, string.Join("\n", assets));
            if (assets.Count > 0)
                outcome.notes.Add("Changed in Unity but NOT SAVED to disk: " + Listed(assets) + Kinds(assets)
                    + ". AssetDatabase.SaveAssets() saves assets, AssetImporter.SaveAndReimport() saves import settings.");
            // So that files the code wrote have their .meta before it is told what changed.
            AssetDatabase.Refresh();
        }
    }
}
