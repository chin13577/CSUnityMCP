using System;
using System.Collections.Generic;
using System.IO;
using UnityEditor;
using UnityEditor.SceneManagement;
using UnityEngine;
using UnityEngine.SceneManagement;

namespace CSUnityMCP
{
    /// Keeps copies of unsaved work outside the project before a Unity that csunitymcp
    /// opened closes by itself. The project stays as it was.
    static class Leftovers
    {
        /// Read by csunitymcp, which tells the user when it opens Unity the next time.
        const string Notice = "unsaved.txt";
        const string FolderKey = "CSUnityMCP.Unsaved";
        const string ToldKey = "CSUnityMCP.ToldUnsaved";

        /// For a user who opens the project before csunitymcp does. The notice stays, because
        /// the Console is easily missed.
        internal static void Tell()
        {
            EditorApplication.update -= Tell;
            var notice = Path.Combine(TestBridge.Folder, Notice);
            if (SessionState.GetBool(ToldKey, false) || !File.Exists(notice))
                return;
            SessionState.SetBool(ToldKey, true);
            Debug.LogWarning("CSUnityMCP: a Unity that it had opened left something that is not in this project. " + File.ReadAllText(notice).TrimEnd());
        }

        /// False if something could not be copied. Only that is then still unsaved.
        internal static bool Keep()
        {
            // After a failure it is tried again and again, which must not fill the disk.
            var folder = SessionState.GetString(FolderKey, "");
            if (folder == "")
                folder = Path.GetFullPath(Path.Combine(TestBridge.Folder, "..", "..", "unsaved", Path.GetFileName(TestBridge.Folder), DateTime.Now.ToString("yyyyMMdd-HHmmss")));
            var kept = new List<string>();
            var failed = new List<string>();
            var lost = new List<string>();
            var values = new List<string>();
            // `copy` returns false if there is nothing to keep.
            void Try(string name, Func<bool> copy)
            {
                try
                {
                    if (copy())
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
                var all = settings ? new UnityEngine.Object[] { AssetImporter.GetAtPath(path) } : AssetDatabase.LoadAllAssetsAtPath(path);
                var dirty = Array.FindAll(all, o => o != null && EditorUtility.IsDirty(o));
                Try(name, () =>
                {
                    var changed = Borrow(path, settings ? ".meta" : "", folder, () =>
                    {
                        if (settings)
                            AssetDatabase.WriteImportSettingsIfDirty(path);
                        else
                            foreach (var o in dirty)
                                AssetDatabase.SaveAssetIfDirty(o);
                    });
                    // Something in the project can keep Unity from saving it, such as version control.
                    // Waiting would not help: nobody else could save it either.
                    foreach (var o in Array.FindAll(dirty, EditorUtility.IsDirty))
                    {
                        AssetDatabase.TryGetGUIDAndLocalFileIdentifier(o, out _, out long id);
                        var file = $"{path}.{o.GetType().Name}.{id}.json";
                        try
                        {
                            File.WriteAllText(Place(folder, file), EditorJsonUtility.ToJson(o, true));
                            values.Add(file);
                        }
                        catch (Exception e)
                        {
                            lost.Add(name + " (" + e.Message + ")");
                        }
                    }
                    return changed;
                });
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
                    return true;
                });
            }

            if (kept.Count > 0)
                Note("Copies of unsaved work are in " + folder + ": " + string.Join(", ", kept));
            if (values.Count > 0)
                Note("Unity could not save some changed objects. Their values are in " + folder + " as JSON. EditorJsonUtility.FromJsonOverwrite puts them back, except import settings, which have to be set again: " + string.Join(", ", values));
            if (lost.Count > 0)
                Note("LOST: Unity could neither save nor copy unsaved changes in " + string.Join(", ", lost));
            if (failed.Count == 0)
            {
                SessionState.EraseString(FolderKey);
                return true;
            }
            // What could be copied is no longer unsaved here: Unity soon loads its file again.
            SessionState.SetString(FolderKey, folder);
            Debug.LogError("CSUnityMCP leaves its Unity open, because it could not copy unsaved work: " + string.Join(", ", failed));
            return false;
        }

        /// Adds a line for csunitymcp to tell, unless an earlier try has left the same.
        static void Note(string line)
        {
            var notice = Path.Combine(TestBridge.Folder, Notice);
            Debug.LogWarning("CSUnityMCP: " + line);
            if (!File.Exists(notice) || Array.IndexOf(File.ReadAllLines(notice), line) < 0)
                File.AppendAllText(notice, line + "\n");
        }

        /// Unity can write an asset only to its own file. So it does, and then the file is
        /// put back as it was. Until then the original lies beside the copy. False if the
        /// file would not have changed: many scripts mark assets without changing them.
        static bool Borrow(string path, string ending, string folder, Action save)
        {
            var place = Place(folder, path + ending);
            var (before, after) = (place + ".before", place + ".after");
            // A package can lie anywhere on the disk.
            path = FileUtil.GetPhysicalPath(path) + ending;
            // Some version control tools keep files read-only.
            var attributes = File.GetAttributes(path);
            File.Copy(path, before, true);
            File.SetAttributes(before, FileAttributes.Normal);
            bool changed;
            try
            {
                File.SetAttributes(path, FileAttributes.Normal);
                save();
                File.Copy(path, after, true);
                changed = !File.ReadAllBytes(after).AsSpan().SequenceEqual(File.ReadAllBytes(before));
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
            // An earlier try can have left a copy, which stays unless there is a newer one.
            if (changed)
                File.Copy(after, place, true);
            File.Delete(after);
            if (!changed)
            {
                // Only folders that are empty go.
                for (var dir = Path.GetDirectoryName(place); dir.Length >= folder.Length && Directory.GetFileSystemEntries(dir).Length == 0; dir = Path.GetDirectoryName(dir))
                    Directory.Delete(dir);
            }
            return changed;
        }

        static string Place(string folder, string path)
        {
            var place = Path.Combine(folder, path);
            Directory.CreateDirectory(Path.GetDirectoryName(place));
            return place;
        }
    }
}
