using System;
using System.Collections.Generic;
using UnityEditor;
using UnityEditor.Compilation;
using UnityEditor.SceneManagement;
using UnityEngine;
using UnityEngine.SceneManagement;
using UnityEditorInternal;

namespace CSUnityMCP
{
    /// Some scripts write values in OnValidate, so loading scripts again marks open
    /// scenes as changed although nobody worked in them. When a request from
    /// csunitymcp made Unity compile, such scenes are loaded again from their file.
    /// Scenes that were marked before that hold the user's work and are left alone.
    [InitializeOnLoad]
    static class ScriptReload
    {
        // Kept in SessionState because statics are lost on a domain reload.
        const string CleanKey = "CSUnityMCP.CleanBeforeReload";
        const string NoteKey = "CSUnityMCP.ReloadNote";
        const string ErrorsKey = "CSUnityMCP.CompileErrors";

        static int looks;
        static string[] clean = new string[0];
        /// Unity has been in the background since the reload, so nobody can have worked in it.
        static bool away;

        static ScriptReload()
        {
            if (Application.isBatchMode)
                return;
            CompilationPipeline.compilationStarted += _ => SessionState.EraseString(ErrorsKey);
            CompilationPipeline.assemblyCompilationFinished += Compiled;
            AssemblyReloadEvents.beforeAssemblyReload += Remember;
            Settling = SessionState.GetString(CleanKey, "") != "";
            if (!Settling)
                return;
            away = !InternalEditorUtility.isApplicationActive;
            EditorApplication.update += Look;
        }

        /// Scripts were just loaded again, and what that did is not dealt with yet.
        internal static bool Settling { get; private set; }

        static void Remember()
        {
            // After a second reload in a row, the state before the first one counts.
            if (Settling || !GameControl.Refreshing && !TestBridge.Refreshing)
                return;
            var unsaved = TestBridge.Unsaved();
            var open = new List<string>();
            for (var i = 0; i < SceneManager.sceneCount; i++)
                open.Add(SceneManager.GetSceneAt(i).path);
            var stage = PrefabStageUtility.GetCurrentPrefabStage();
            if (stage != null)
                open.Add(stage.assetPath);
            open.RemoveAll(path => string.IsNullOrEmpty(path) || Array.IndexOf(unsaved, path) >= 0);
            SessionState.SetString(CleanKey, "\n" + string.Join("\n", open));
        }

        static void Look()
        {
            away &= !InternalEditorUtility.isApplicationActive;
            if (!Settling || EditorApplication.isCompiling || EditorApplication.isUpdating || ++looks < 4)
                return;
            clean = SessionState.GetString(CleanKey, "").Split('\n');
            SessionState.EraseString(CleanKey);
            Settling = false;
            // Nobody can have worked in Unity within these few updates either.
            PutBack();
        }

        /// For marks that come later, such as from scripts that follow the size of
        /// something once it is laid out. To be called right before the marks count.
        internal static void PutBackLate()
        {
            if (away)
                PutBack();
        }

        static void PutBack()
        {
            var marked = TestBridge.Unsaved();
            if (marked.Length == 0 || EditorApplication.isPlayingOrWillChangePlaymode || Array.Exists(marked, m => Array.IndexOf(clean, m) < 0))
                return;
            if (LoadAgain())
                SessionState.SetString(NoteKey, "Loading the new scripts marked " + string.Join(", ", marked)
                    + " as changed, although nobody had worked there. It was loaded again from its file.");
        }

        /// What was loaded again since this was last asked, or null.
        internal static string TakeNote()
        {
            var note = SessionState.GetString(NoteKey, "");
            SessionState.EraseString(NoteKey);
            return note == "" ? null : note;
        }

        /// The open scenes, or null when one of them has never been saved.
        internal static SceneSetup[] OpenScenes()
        {
            for (var i = 0; i < SceneManager.sceneCount; i++)
                if (string.IsNullOrEmpty(SceneManager.GetSceneAt(i).path))
                    return null;
            return EditorSceneManager.GetSceneManagerSetup();
        }

        /// Loads what is marked as changed again from its file, which drops the
        /// changes. Only for scenes that are certain to hold no work of the user.
        static bool LoadAgain()
        {
            LoadStageAgain();
            if (TestBridge.Unsaved().Length == 0)
                return true;
            var open = OpenScenes();
            if (open == null)
                return false;
            LoadScenesAgain(open);
            return true;
        }

        internal static void LoadScenesAgain(SceneSetup[] scenes)
        {
            EditorSceneManager.NewScene(NewSceneSetup.EmptyScene, NewSceneMode.Single);
            EditorSceneManager.RestoreSceneManagerSetup(scenes);
        }

        /// The path of the prefab that was open and marked in Prefab Mode, or null.
        internal static string LoadStageAgain()
        {
            var stage = PrefabStageUtility.GetCurrentPrefabStage();
            if (stage == null || !stage.scene.isDirty)
                return null;
            var path = stage.assetPath;
            stage.ClearDirtiness();
            StageUtility.GoToMainStage();
            PrefabStageUtility.OpenPrefab(path);
            return path;
        }

        // ---- Compile errors

        static void Compiled(string assembly, CompilerMessage[] messages)
        {
            var text = SessionState.GetString(ErrorsKey, "");
            foreach (var m in messages)
                if (m.type == CompilerMessageType.Error && text.Length < 8000 && !text.Contains(m.message))
                    text += "\n" + m.message;
            SessionState.SetString(ErrorsKey, text);
        }

        /// The errors of the last compilation, each on its own line, or where to find them.
        internal static string Errors()
        {
            var text = SessionState.GetString(ErrorsKey, "");
            return text == "" ? " compile_check or console_log shows the errors." : text;
        }
    }
}
