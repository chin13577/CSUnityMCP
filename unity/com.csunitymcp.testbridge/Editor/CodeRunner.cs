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
    /// only when nothing is unsaved, so whatever is unsaved afterwards is its own.
    static class CodeRunner
    {
        internal class Outcome
        {
            public string how, text;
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
            var unsaved = UsersWork();
            return unsaved.Count == 0 ? null
                : "Unity has unsaved work in " + unsaved.Count + (unsaved.Count == 1 ? " file" : " files") + Kinds(unsaved) + "." + nothing
                    + " Nothing was saved or discarded." + hint + "\nMarked as changed; scripts that run in the editor can cause this too, not only the user:\n" + Detailed(unsaved);
        }

        /// What the user has not saved, in words; empty when there is nothing.
        internal static string UnsavedByUser()
        {
            var unsaved = UsersWork();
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

        static string Listed(List<string> names) =>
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
                    kind = name.StartsWith("Assets/") ? "without extension" : "untitled scene";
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
        static List<string> DirtyAssets()
        {
            var names = new SortedSet<string>(StringComparer.Ordinal);
            foreach (var (name, _) in Marked())
                names.Add(name);
            names.RemoveWhere(OnDisk.Same);
            return new List<string>(names);
        }

        static IEnumerable<(string name, UnityEngine.Object o)> Marked()
        {
            foreach (var o in Resources.FindObjectsOfTypeAll<UnityEngine.Object>())
                if (EditorUtility.IsPersistent(o) && EditorUtility.IsDirty(o))
                {
                    var path = AssetDatabase.GetAssetPath(o);
                    if (!path.StartsWith("Assets/"))
                        continue;
                    if (o is AssetImporter)
                        yield return (Settings + path, o);
                    else if (Savable(o, path))
                        yield return (path, o);
                }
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

        internal static Outcome Run(string file, float seconds)
        {
            var symbols = Path.ChangeExtension(file, ".pdb");
            var assembly = Assembly.Load(File.ReadAllBytes(file), File.Exists(symbols) ? File.ReadAllBytes(symbols) : null);
            var entry = (Func<object>)Delegate.CreateDelegate(typeof(Func<object>), assembly.GetType("CodeFromAI").GetMethod("Run"));
            var editing = !EditorApplication.isPlaying;
            var scenes = editing ? OpenScenes() : null;
            var users = editing ? UsersWork() : null;
            var openWork = editing ? TestBridge.Unsaved() : null;
            var outcome = new Outcome();
            var gate = new object();
            var over = false;
            var main = Thread.CurrentThread;
            var ended = new ManualResetEvent(false);
            var watch = new Thread(() =>
            {
                if (ended.WaitOne(TimeSpan.FromSeconds(seconds)))
                    return;
                lock (gate)
                    if (!over)
                        main.Abort();
            }) { IsBackground = true };
            watch.Start();
            OnDisk.StartNoting();
            try
            {
                var result = entry();
                // Reading the result can run the code's own iterators.
                outcome.text = Describe(result);
                outcome.how = "returned";
                lock (gate)
                    over = true;
            }
            catch (ThreadAbortException)
            {
                Thread.ResetAbort();
                over = true;
                outcome.how = "stopped";
                outcome.text = "";
            }
            catch (Exception e)
            {
                lock (gate)
                    over = true;
                outcome.how = "threw";
                outcome.text = Trace(e);
            }
            finally
            {
                ended.Set();
                OnDisk.KeepNotes();
            }
            if (editing)
                Tidy(scenes, users, openWork, outcome);
            return outcome;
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

        static SceneSetup[] OpenScenes()
        {
            for (var i = 0; i < SceneManager.sceneCount; i++)
                if (string.IsNullOrEmpty(SceneManager.GetSceneAt(i).path))
                    return null;
            return EditorSceneManager.GetSceneManagerSetup();
        }

        /// `users` and `openWork`: what was unsaved before the code ran, in total
        /// and in open scenes and Prefab Mode only.
        static void Tidy(SceneSetup[] before, List<string> users, string[] openWork, Outcome outcome)
        {
            if (EditorApplication.isPlayingOrWillChangePlaymode)
            {
                EditorApplication.ExitPlaymode();
                outcome.notes.Add("The code tried to start the game. That was called off; use play_mode.");
            }
            var stage = PrefabStageUtility.GetCurrentPrefabStage();
            if (stage != null && stage.scene.isDirty && Array.IndexOf(openWork, stage.assetPath) < 0)
            {
                var path = stage.assetPath;
                stage.ClearDirtiness();
                StageUtility.GoToMainStage();
                PrefabStageUtility.OpenPrefab(path);
                outcome.notes.Add($"NOT KEPT: changes to {path} in Prefab Mode that the code did not save.");
            }
            var unsaved = TestBridge.Unsaved();
            if (openWork.Length > 0)
            {
                // Loading anything again would lose the user's own work.
                outcome.notes.Add("The user has unsaved work in " + string.Join(", ", openWork)
                    + ", so nothing was loaded again. What the code changed in open scenes without saving is still there, unsaved: "
                    + (unsaved.Length == 0 ? "nothing" : string.Join(", ", unsaved)) + ".");
            }
            else if (unsaved.Length > 0 && before != null)
            {
                // Everything was saved before the code ran, within this same tick.
                EditorSceneManager.NewScene(NewSceneSetup.EmptyScene, NewSceneMode.Single);
                EditorSceneManager.RestoreSceneManagerSetup(before);
                outcome.notes.Add("NOT KEPT: scene changes that the code did not save (" + string.Join(", ", unsaved)
                    + "). The scenes were loaded again as they are on disk. To keep changes, save in the same code: EditorSceneManager.SaveOpenScenes().");
            }
            else if (unsaved.Length > 0)
                outcome.notes.Add("Unsaved in Unity now: " + string.Join(", ", unsaved) + ".");
            var dirty = DirtyAssets();
            var gone = users.FindAll(u => !dirty.Contains(u) && Array.IndexOf(unsaved, u) < 0);
            if (gone.Count > 0)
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
