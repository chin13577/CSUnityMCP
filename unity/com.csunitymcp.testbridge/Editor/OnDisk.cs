using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using System.Reflection;
using UnityEditor;
using UnityEditorInternal;
using UnityEngine;

namespace CSUnityMCP
{
    /// Tells whether an asset that Unity marks as changed really differs from its
    /// file. Inspectors and editor windows often set the mark without a change.
    static class OnDisk
    {
        const long Largest = 20 << 20;

        /// Messages that Unity sends to an object when a copy of it is loaded or destroyed.
        static readonly string[] Messages = { "Awake", "OnEnable", "OnDisable", "OnDestroy", "OnValidate", "Reset" };

        /// True only when that is certain. Anything that cannot be compared is false.
        /// Only ScriptableObjects are, because other kinds may hold data that the JSON leaves out.
        internal static bool Same(string path)
        {
            try
            {
                var file = new FileInfo(Path.GetFullPath(Path.Combine(Application.dataPath, "..", FileUtil.GetPhysicalPath(path))));
                if (!path.EndsWith(".asset", StringComparison.OrdinalIgnoreCase) || !file.Exists || file.Length > Largest)
                    return false;
                var here = AssetDatabase.LoadAllAssetsAtPath(path);
                if (here.Length == 0 || !here.All(o => o is ScriptableObject))
                    return false;
                if (Saved().TryGetValue(path, out var saved) && saved == Hash(here) + " " + Hash(file))
                    return true;
                if (!here.All(Quiet))
                    return false;
                var text = File.ReadAllText(file.FullName);
                // An object that is only in the file could have a class that is not quiet.
                if (!text.StartsWith("%YAML") || text.Split('\n').Count(l => l.StartsWith("--- !u!")) != here.Length)
                    return false;
                var there = InternalEditorUtility.LoadSerializedFileAndForget(path);
                try
                {
                    return Texts(here).SequenceEqual(Texts(there));
                }
                finally
                {
                    foreach (var copy in there)
                        if (copy != null && !EditorUtility.IsPersistent(copy))
                            UnityEngine.Object.DestroyImmediate(copy);
                }
            }
            catch (Exception)
            {
                return false;
            }
        }

        /// Loading a copy runs no code of its class. Without this, a class that keeps
        /// its instance in a static field would be left with the destroyed copy.
        static bool Quiet(UnityEngine.Object o)
        {
            if (o is ISerializationCallbackReceiver || o.GetType() == typeof(ScriptableObject))
                return false;
            for (var type = o.GetType(); type != typeof(ScriptableObject); type = type.BaseType)
                if (type.GetMethods(BindingFlags.Instance | BindingFlags.Static | BindingFlags.Public | BindingFlags.NonPublic | BindingFlags.DeclaredOnly)
                    .Any(m => Array.IndexOf(Messages, m.Name) >= 0))
                    return false;
            return true;
        }

        // ---- What code saved, for classes of which no copy may be loaded

        const string SavedKey = "CSUnityMCP.SavedByCode";

        /// What each asset held when it was last written; null while no code runs.
        static Dictionary<string, string> written;

        class Watch : AssetModificationProcessor
        {
            static string[] OnWillSaveAssets(string[] paths)
            {
                if (written != null)
                    foreach (var path in paths)
                        Note(path);
                return paths;
            }
        }

        static void Note(string path)
        {
            written.Remove(path);
            try
            {
                if (!path.EndsWith(".asset", StringComparison.OrdinalIgnoreCase) || new FileInfo(path).Length > Largest)
                    return;
                var here = AssetDatabase.LoadAllAssetsAtPath(path);
                if (here.Length > 0 && here.All(o => o is ScriptableObject))
                    written[path] = Hash(here);
            }
            catch (Exception)
            {
                // Not remembered, so the mark counts as unsaved work.
            }
        }

        internal static void StartNoting() => written = new Dictionary<string, string>();

        /// Kept in SessionState because statics are lost on a domain reload.
        internal static void KeepNotes()
        {
            var all = Saved();
            foreach (var one in written)
                // Still marked: it was not written after all, or changed again since.
                if (File.Exists(one.Key) && !AssetDatabase.LoadAllAssetsAtPath(one.Key).Any(EditorUtility.IsDirty))
                    all[one.Key] = one.Value + " " + Hash(new FileInfo(one.Key));
            written = null;
            SessionState.SetString(SavedKey, string.Join("\n", all.Select(a => a.Value + " " + a.Key)));
        }

        /// By path: the hash of what Unity held and that of the file.
        static Dictionary<string, string> Saved()
        {
            var all = new Dictionary<string, string>();
            foreach (var line in SessionState.GetString(SavedKey, "").Split('\n'))
            {
                var parts = line.Split(new[] { ' ' }, 3);
                if (parts.Length == 3)
                    all[parts[2]] = parts[0] + " " + parts[1];
            }
            return all;
        }

        static string Hash(UnityEngine.Object[] objects) => Hash128.Compute(string.Join("\n", Texts(objects))).ToString();
        static string Hash(FileInfo file) => Hash128.Compute(File.ReadAllBytes(file.FullName)).ToString();

        static string[] Texts(UnityEngine.Object[] objects) =>
            objects.Select(o => o.GetType().FullName + EditorJsonUtility.ToJson(o)).OrderBy(t => t, StringComparer.Ordinal).ToArray();
    }
}
