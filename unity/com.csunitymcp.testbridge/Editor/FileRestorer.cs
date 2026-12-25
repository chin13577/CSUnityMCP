using System;
using System.Collections.Generic;
using System.IO;
using UnityEditor;
using UnityEditor.SceneManagement;
using UnityEngine;
using UnityEngine.SceneManagement;

namespace CSUnityMCP
{
    /// Puts several files back in one editor tick: all of them, or none.
    static class FileRestorer
    {
        [Serializable] class Entry
        {
            /// now and then are copies; empty means the file does not exist.
            public string path, now, then;
        }

        [Serializable] class Listing
        {
            public List<Entry> files = new List<Entry>();
        }

        static List<Entry> Read(string listFile) => JsonUtility.FromJson<Listing>(File.ReadAllText(listFile)).files;

        /// Only brings back files that are missing now, which cannot touch anyone's work.
        internal static bool OnlyAdds(string listFile) => Read(listFile).TrueForAll(f => f.now == "" && f.then != "");

        /// Returns why nothing was done, or null.
        internal static string Restore(string listFile)
        {
            const string Nothing = " Nothing was changed.";
            if (EditorApplication.isPlayingOrWillChangePlaymode)
                return "Unity is in Play Mode. The game was not stopped." + Nothing + GameControl.HowToStop;
            var files = Read(listFile);
            var stage = PrefabStageUtility.GetCurrentPrefabStage();
            foreach (var f in files)
            {
                if (!f.path.StartsWith("Assets/") || Array.IndexOf(f.path.Split('/', '\\'), "..") >= 0)
                    return "Only files in Assets can be changed." + Nothing;
                if (stage != null && string.Equals(stage.assetPath, f.path, StringComparison.OrdinalIgnoreCase))
                    return $"{f.path} is open in Prefab Mode. Leave Prefab Mode first." + Nothing;
                if (!Holds(f.path, f.now))
                    return $"{f.path} was changed again since." + Nothing;
                for (var i = 0; i < SceneManager.sceneCount; i++)
                    if (f.then == "" && string.Equals(SceneManager.GetSceneAt(i).path, f.path, StringComparison.OrdinalIgnoreCase))
                        return $"{f.path} would be deleted, but it is open in Unity. Open another scene first." + Nothing;
            }

            var done = 0;
            try
            {
                for (; done < files.Count; done++)
                    Put(files[done].path, files[done].then);
            }
            catch (Exception e)
            {
                for (var i = Math.Min(done, files.Count - 1); i >= 0; i--)
                    Put(files[i].path, files[i].now);
                return $"Unity could not write {files[done].path}: {e.Message}" + Nothing;
            }
            Tidy(files);
            AssetDatabase.Refresh();
            ReloadScenes(files);
            return null;
        }

        static bool Holds(string path, string copy)
        {
            if (copy == "" || !File.Exists(path))
                return copy == "" && !File.Exists(path);
            return File.ReadAllBytes(path).AsSpan().SequenceEqual(File.ReadAllBytes(copy));
        }

        static void Put(string path, string copy)
        {
            for (var attempt = 0; ; attempt++)
            {
                try
                {
                    if (copy == "")
                    {
                        if (File.Exists(path))
                            File.Delete(path);
                        return;
                    }
                    Directory.CreateDirectory(Path.GetDirectoryName(path));
                    File.WriteAllBytes(path, File.ReadAllBytes(copy));
                    return;
                }
                // Other programs, such as virus scanners, hold files briefly.
                catch (IOException) when (attempt < 20)
                {
                    System.Threading.Thread.Sleep(50);
                }
            }
        }

        /// Folders and .meta files that only belonged to deleted files.
        static void Tidy(List<Entry> files)
        {
            var gone = files.FindAll(f => f.then == "");
            gone.Sort((a, b) => b.path.Length.CompareTo(a.path.Length));
            foreach (var f in gone)
            {
                var owner = f.path.EndsWith(".meta") ? f.path.Substring(0, f.path.Length - 5) : null;
                if (owner == null)
                    File.Delete(f.path + ".meta");
                else if (Directory.Exists(owner) && Directory.GetFileSystemEntries(owner).Length == 0)
                    Directory.Delete(owner);
            }
        }

        static void ReloadScenes(List<Entry> files)
        {
            for (var i = 0; i < SceneManager.sceneCount; i++)
            {
                var path = SceneManager.GetSceneAt(i).path;
                if (string.IsNullOrEmpty(path))
                    return; // an untitled scene cannot be opened again
            }
            var touched = false;
            for (var i = 0; i < SceneManager.sceneCount; i++)
            {
                var path = SceneManager.GetSceneAt(i).path;
                touched |= files.Exists(f => string.Equals(f.path, path, StringComparison.OrdinalIgnoreCase));
            }
            if (!touched)
                return;
            var open = EditorSceneManager.GetSceneManagerSetup();
            EditorSceneManager.NewScene(NewSceneSetup.EmptyScene, NewSceneMode.Single);
            EditorSceneManager.RestoreSceneManagerSetup(open);
        }
    }
}
