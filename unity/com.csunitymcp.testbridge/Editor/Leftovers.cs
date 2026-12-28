using System;
using System.Collections.Generic;
using System.IO;
using UnityEditor;
using UnityEditor.SceneManagement;
using UnityEngine;
using UnityEngine.SceneManagement;

namespace CSUnityMCP
{
    /// Keeps copies of unsaved work outside the project before a Unity without a
    /// window closes, because nobody can save it there. The project stays as it was.
    static class Leftovers
    {
        /// Read by csunitymcp, which tells the user when it opens Unity the next time.
        const string Notice = "unsaved.txt";

        /// False if something could not be copied. That is then still unsaved.
        internal static bool Keep()
        {
            var folder = Path.Combine(TestBridge.Folder, "..", "..", "unsaved", Path.GetFileName(TestBridge.Folder), DateTime.Now.ToString("yyyyMMdd-HHmmss"));
            folder = Path.GetFullPath(folder);
            var kept = new List<string>();
            var failed = new List<string>();
            void Try(string name, Action copy)
            {
                try
                {
                    copy();
                    kept.Add(name);
                }
                catch (Exception e)
                {
                    failed.Add(name + " (" + e.Message + ")");
                }
            }

            // Assets come first: saving a prefab or scene can make Unity write changed assets too.
            foreach (var name in CodeRunner.DirtyAssets())
            {
                var path = CodeRunner.AssetOf(name, out var settings);
                if (settings)
                    Try(name, () => Borrow(path, ".meta", folder, () =>
                    {
                        if (!AssetDatabase.WriteImportSettingsIfDirty(path))
                            throw new IOException("Unity did not save it");
                    }));
                else
                    Try(name, () => Borrow(path, "", folder, () =>
                    {
                        foreach (var o in AssetDatabase.LoadAllAssetsAtPath(path))
                            if (o != null && EditorUtility.IsDirty(o))
                            {
                                AssetDatabase.SaveAssetIfDirty(o);
                                if (EditorUtility.IsDirty(o))
                                    throw new IOException("Unity did not save it");
                            }
                    }));
            }
            var stage = PrefabStageUtility.GetCurrentPrefabStage();
            if (stage != null && stage.scene.isDirty)
                Try(stage.assetPath, () => Borrow(stage.assetPath, "", folder, () =>
                {
                    PrefabUtility.SaveAsPrefabAsset(stage.prefabContentsRoot, stage.assetPath, out var done);
                    if (!done)
                        throw new IOException("Unity did not save it");
                }));
            for (var i = 0; i < SceneManager.sceneCount; i++)
            {
                var scene = SceneManager.GetSceneAt(i);
                if (!scene.isDirty)
                    continue;
                var untitled = string.IsNullOrEmpty(scene.path);
                var path = untitled ? $"untitled-{i + 1}.unity" : scene.path;
                Try(untitled ? "an untitled scene" : path, () =>
                {
                    const string temp = "Temp/csunitymcp-unsaved.unity";
                    if (!EditorSceneManager.SaveScene(scene, temp, true))
                        throw new IOException("Unity did not save it");
                    File.Copy(temp, Place(folder, path), true);
                    File.Delete(temp);
                });
            }

            if (kept.Count > 0)
            {
                var note = "Copies are in " + folder + " of: " + string.Join(", ", kept);
                Debug.LogWarning("CSUnityMCP closes its windowless Unity with unsaved work, which is not in the project. " + note);
                File.AppendAllText(Path.Combine(TestBridge.Folder, Notice), note + "\n");
            }
            if (failed.Count > 0)
                Debug.LogError("CSUnityMCP leaves its windowless Unity open, because it could not copy unsaved work: " + string.Join(", ", failed));
            return failed.Count == 0;
        }

        /// Unity can write an asset only to its own file. So it does, and then the file is
        /// put back as it was. Until then the original lies beside the copy.
        static void Borrow(string path, string ending, string folder, Action save)
        {
            var place = Place(folder, path + ending);
            var before = place + ".before";
            // A package can lie anywhere on the disk.
            path = FileUtil.GetPhysicalPath(path) + ending;
            // Some version control tools keep files read-only.
            var attributes = File.GetAttributes(path);
            File.Copy(path, before, true);
            File.SetAttributes(before, FileAttributes.Normal);
            try
            {
                File.SetAttributes(path, FileAttributes.Normal);
                save();
                File.Copy(path, place, true);
            }
            finally
            {
                for (var attempt = 0; ; attempt++)
                {
                    try
                    {
                        File.Copy(before, path, true);
                        File.SetAttributes(path, attributes);
                        break;
                    }
                    // Other programs, such as virus scanners, hold new files briefly.
                    catch (IOException) when (attempt < 40)
                    {
                        System.Threading.Thread.Sleep(50);
                    }
                }
            }
            File.Delete(before);
        }

        static string Place(string folder, string path)
        {
            var place = Path.Combine(folder, path);
            Directory.CreateDirectory(Path.GetDirectoryName(place));
            return place;
        }
    }
}
