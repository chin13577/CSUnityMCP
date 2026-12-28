using System;
using System.IO;
using System.Reflection;
using UnityEditor;
using UnityEngine;
using UnityEngine.LowLevel;
using UnityEngine.PlayerLoop;
using UnityEngine.Rendering;

namespace CSUnityMCP
{
    /// The Unity without a window that csunitymcp opens to save memory. It
    /// closes when nobody has asked it for anything for a while.
    [InitializeOnLoad]
    static class Headless
    {
        const string UsedKey = "CSUnityMCP.Used";
        const string ClosingKey = "CSUnityMCP.Closing";
        const string AbandonedKey = "CSUnityMCP.Abandoned";
        const string SizeName = "csunitymcp windowless";

        /// This Unity has no window, and csunitymcp opened it.
        internal static readonly bool On;
        /// Neither the user nor csunitymcp works here: other windowless runs, and Unity's own import helpers.
        internal static readonly bool Unused;

        /// Seconds that unsaved work waits for someone to save it.
        static float Patience => float.TryParse(Argument("-csunitymcpPatience"), out var seconds) ? seconds : 600;

        static double nextTick;
        static double lastFrame = -9;
        static Action act;
        static readonly bool graphics;

        static Headless()
        {
            var ours = Argument("-csunitymcpServer") != null && !AssetDatabase.IsAssetImportWorkerProcess();
            On = Application.isBatchMode && ours;
            Unused = Application.isBatchMode && !ours;
            graphics = SystemInfo.graphicsDeviceType != GraphicsDeviceType.Null;
            if (On)
                EditorApplication.update += Tick;
        }

        internal static bool Graphics => graphics;

        /// Unity complains about its Game view when it cannot draw it. Can run on any thread.
        internal static bool Expected(string message) => On && !graphics && message.StartsWith("No graphic device is available to ");

        /// Said in the heartbeat before it closes, so that no new request comes.
        internal static bool Closing => On && SessionState.GetBool(ClosingKey, false);

        internal static string Argument(string name)
        {
            var args = Environment.GetCommandLineArgs();
            var i = Array.IndexOf(args, name);
            return i >= 0 && i + 1 < args.Length ? args[i + 1] : null;
        }

        /// Somebody has just asked for something.
        internal static void Used() => SessionState.SetFloat(UsedKey, (float)EditorApplication.timeSinceStartup);

        internal static double Idle => EditorApplication.timeSinceStartup - SessionState.GetFloat(UsedKey, 0);

        static bool Working => GameControl.Working || TestBridge.Testing || EditorApplication.isPlayingOrWillChangePlaymode
            || EditorApplication.isCompiling || EditorApplication.isUpdating || TestBridge.Waiting();

        static void Tick()
        {
            if (EditorApplication.timeSinceStartup < nextTick)
                return;
            nextTick = EditorApplication.timeSinceStartup + 1;
            if (Working)
            {
                Used();
                SessionState.SetBool(ClosingKey, false);
                return;
            }
            if (SessionState.GetFloat(UsedKey, 0) == 0)
                Used();
            var limit = int.TryParse(Argument("-csunitymcpIdle"), out var seconds) ? seconds : 120;
            if (Idle < limit)
                SessionState.SetBool(ClosingKey, false);
            // The session may still save it, but it must not keep the user out of the project for good.
            else if (Idle < Patience && CodeRunner.WorthWaiting().Count > 0)
            {
                SessionState.SetBool(ClosingKey, false);
                // Looking through everything that is loaded takes a while in a large project.
                nextTick += 10;
            }
            // The heartbeat has said so since the last tick, and nothing has come in.
            else if (Closing)
            {
                if (Leftovers.Keep())
                    EditorApplication.Exit(0);
                else
                {
                    // It takes requests again, and tries once more after the same time.
                    SessionState.SetBool(ClosingKey, false);
                    Used();
                }
            }
            else
                SayClosing();
        }

        /// From here on csunitymcp waits for the end instead of asking for something.
        internal static void SayClosing()
        {
            SessionState.SetBool(ClosingKey, true);
            TestBridge.Beat();
        }

        /// Whether nobody is left who could still save what is unsaved here, and copies of it
        /// are kept. There is no window in which the user could save it.
        internal static bool GivenUp()
        {
            var now = (float)EditorApplication.timeSinceStartup;
            var since = SessionState.GetFloat(AbandonedKey, -1);
            if (since < 0)
                SessionState.SetFloat(AbandonedKey, since = now);
            if (!On || now - since < Patience)
                return false;
            if (Leftovers.Keep())
                return true;
            // Rather open than lost. It tries again after the same time.
            SessionState.SetFloat(AbandonedKey, now);
            return false;
        }

        internal static void NotGivenUp() => SessionState.EraseFloat(AbandonedKey);

        /// Without a window, Unity knows the size of the game's screen only while it works on a
        /// frame, and outside of that nothing beyond 640x480 can be clicked. So this has `what`
        /// called in every frame. False if no frames come, such as outside Play Mode.
        internal static bool InFrame(Action what)
        {
            if (!On || !EditorApplication.isPlaying || EditorApplication.isPaused)
                return false;
            act = what;
            var now = EditorApplication.timeSinceStartup;
            if (now - lastFrame < 1)
                return true;
            // A game can put a player loop of its own in place at any time.
            var loop = PlayerLoop.GetCurrentPlayerLoop();
            for (var i = 0; loop.subSystemList != null && i < loop.subSystemList.Length; i++)
            {
                var inside = loop.subSystemList[i].subSystemList;
                if (loop.subSystemList[i].type != typeof(Update) || inside == null || Array.Exists(inside, s => s.type == typeof(Headless)))
                    continue;
                Array.Resize(ref inside, inside.Length + 1);
                inside[inside.Length - 1] = new PlayerLoopSystem { type = typeof(Headless), updateDelegate = Frame };
                loop.subSystemList[i].subSystemList = inside;
                PlayerLoop.SetPlayerLoop(loop);
            }
            return false;
        }

        static void Frame()
        {
            if (!EditorApplication.isPlaying)
                return;
            lastFrame = EditorApplication.timeSinceStartup;
            act?.Invoke();
        }

        /// The game takes its screen size from the Game view, and draws only if there is one.
        internal static void ShowGame()
        {
            if (!On)
                return;
            var editor = typeof(Editor).Assembly;
            var type = editor.GetType("UnityEditor.GameView");
            var open = Resources.FindObjectsOfTypeAll(type);
            var view = open.Length > 0 ? (EditorWindow)open[0] : EditorWindow.GetWindow(type);
            const BindingFlags any = BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic;
            var sizes = editor.GetType("UnityEditor.GameViewSizes");
            var one = sizes.BaseType.GetProperty("instance", BindingFlags.Static | BindingFlags.Public).GetValue(null);
            var group = sizes.GetProperty("currentGroup").GetValue(one);
            var kind = group.GetType();
            var count = (int)kind.GetMethod("GetTotalCount").Invoke(group, null);
            var index = -1;
            for (var i = 0; i < count && index < 0; i++)
            {
                var size = kind.GetMethod("GetGameViewSize").Invoke(group, new object[] { i });
                if ((string)size.GetType().GetProperty("baseText").GetValue(size) == SizeName)
                    index = i;
            }
            if (index < 0)
            {
                // Only added in memory: the list on disk belongs to the user.
                var upright = PlayerSettings.defaultInterfaceOrientation == UIOrientation.Portrait
                    || PlayerSettings.defaultInterfaceOrientation == UIOrientation.PortraitUpsideDown;
                var mobile = EditorUserBuildSettings.activeBuildTarget == BuildTarget.Android || EditorUserBuildSettings.activeBuildTarget == BuildTarget.iOS;
                var (w, h) = upright && mobile ? (1080, 1920) : (1920, 1080);
                var sizeType = editor.GetType("UnityEditor.GameViewSize");
                var fixedSize = Enum.Parse(editor.GetType("UnityEditor.GameViewSizeType"), "FixedResolution");
                kind.GetMethod("AddCustomSize").Invoke(group, new[] { Activator.CreateInstance(sizeType, fixedSize, w, h, SizeName) });
                index = count;
            }
            type.GetProperty("selectedSizeIndex", any).SetValue(view, index);
        }
    }
}
