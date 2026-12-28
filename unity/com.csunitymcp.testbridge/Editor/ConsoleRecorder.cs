using System;
using System.Collections.Generic;
using System.IO;
using System.Text;
using UnityEditor;
using UnityEditor.Compilation;
using UnityEngine;

namespace CSUnityMCP
{
    /// Copies console messages to a file outside the project, so csunitymcp can
    /// read them even while Unity is busy, hangs or has been closed.
    [InitializeOnLoad]
    static class ConsoleRecorder
    {
        [Serializable] class Line
        {
            public int n, count;
            public long timeMs;
            public string type, message, stack;
            public bool playing;
        }

        const string NumberKey = "CSUnityMCP.LogNumber";
        const string OldKey = "CSUnityMCP.LogStarted";
        const long MaxBytes = 4 << 20;

        static readonly List<Line> Waiting = new List<Line>();
        static double nextWrite;
        static bool playing;

        internal static int Last => SessionState.GetInt(NumberKey, 0);

        static string FilePath => Path.Combine(TestBridge.Folder, "console.ndjson");

        static ConsoleRecorder()
        {
            if (Headless.Unused)
                return;
            if (!SessionState.GetBool(OldKey, false))
            {
                SessionState.SetBool(OldKey, true);
                // Go on counting, so that "newer than message 12" stays true after a restart.
                SessionState.SetInt(NumberKey, LastSaved());
                File.Delete(FilePath);
                File.Delete(FilePath + ".old");
                File.WriteAllText(FilePath, "");
            }
            playing = EditorApplication.isPlayingOrWillChangePlaymode;
            Application.logMessageReceivedThreaded += Add;
            CompilationPipeline.assemblyCompilationFinished += Compiled;
            EditorApplication.playModeStateChanged += _ => { playing = EditorApplication.isPlayingOrWillChangePlaymode; Listen(); };
            AssemblyReloadEvents.beforeAssemblyReload += Save;
            EditorApplication.quitting += Save;
            EditorApplication.update += () =>
            {
                if (!playing)
                    Listen();
                if (EditorApplication.timeSinceStartup < nextWrite)
                    return;
                nextWrite = EditorApplication.timeSinceStartup + 0.25;
                Save();
            };
        }

        /// Shortly after a game has ended, Unity stops calling handlers of messages
        /// although they are still there, until one is added. Taking Add out and in
        /// again for that could miss some.
        static void Listen()
        {
            Application.logMessageReceivedThreaded += Nothing;
            Application.logMessageReceivedThreaded -= Nothing;
        }

        static readonly Application.LogCallback Nothing = (message, stack, type) => { };

        static int LastSaved()
        {
            foreach (var path in new[] { FilePath, FilePath + ".old" })
            {
                if (!File.Exists(path))
                    continue;
                var lines = File.ReadAllLines(path);
                for (var i = lines.Length - 1; i >= 0; i--)
                {
                    try
                    {
                        var line = JsonUtility.FromJson<Line>(lines[i]);
                        if (line != null && line.n > 0)
                            return line.n;
                    }
                    catch (ArgumentException)
                    {
                        // Cut off by a crash; the one before it counts.
                    }
                }
            }
            return Last;
        }

        static void Compiled(string assembly, CompilerMessage[] messages)
        {
            foreach (var m in messages)
                if (m.type == CompilerMessageType.Error)
                    Add(m.message, "", "Compile error");
        }

        static void Add(string message, string stack, LogType type) => Add(message, stack, type.ToString());

        /// Can run on any thread.
        static void Add(string message, string stack, string type)
        {
            if (Headless.Expected(message))
                return;
            message = Cut(message, 4000);
            stack = Cut(stack, 3000);
            lock (Waiting)
            {
                // A message logged every frame would otherwise fill the file.
                foreach (var w in Waiting)
                    if (w.message == message && w.type == type && w.stack == stack)
                    {
                        w.count++;
                        return;
                    }
                if (Waiting.Count >= 500)
                    return;
                Waiting.Add(new Line
                {
                    count = 1, type = type, message = message, stack = stack, playing = playing,
                    timeMs = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds(),
                });
            }
        }

        static string Cut(string s, int most) => s == null ? "" : s.Length <= most ? s : s.Substring(0, most) + "...";

        internal static void Save()
        {
            var text = new StringBuilder();
            lock (Waiting)
            {
                if (Waiting.Count == 0)
                    return;
                var n = Last;
                foreach (var w in Waiting)
                {
                    w.n = ++n;
                    text.Append(JsonUtility.ToJson(w)).Append('\n');
                }
                try
                {
                    var file = new FileInfo(FilePath);
                    if (file.Exists && file.Length > MaxBytes)
                    {
                        File.Delete(FilePath + ".old");
                        File.Move(FilePath, FilePath + ".old");
                    }
                    File.AppendAllText(FilePath, text.ToString());
                }
                catch (IOException)
                {
                    return; // csunitymcp is reading it; the next round writes them
                }
                SessionState.SetInt(NumberKey, n);
                Waiting.Clear();
            }
        }
    }
}
