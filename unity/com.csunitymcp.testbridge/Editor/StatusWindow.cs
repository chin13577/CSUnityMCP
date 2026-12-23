using System;
using System.IO;
using UnityEditor;
using UnityEngine;

namespace CSUnityMCP
{
    class StatusWindow : EditorWindow
    {
        [Serializable] class ServerInfo
        {
            public int pid;
            public string version;
        }

        ServerInfo server;
        double nextLook;

        [MenuItem("Window/CSUnityMCP")]
        static void Open() => GetWindow<StatusWindow>("CSUnityMCP").minSize = new Vector2(340, 250);

        void OnInspectorUpdate()
        {
            if (EditorApplication.timeSinceStartup < nextLook)
                return;
            nextLook = EditorApplication.timeSinceStartup + 2;
            server = FindServer();
            Repaint();
        }

        static ServerInfo FindServer()
        {
            try
            {
                var file = Path.Combine(TestBridge.Folder, "server.json");
                if (!File.Exists(file))
                    return null;
                var info = JsonUtility.FromJson<ServerInfo>(File.ReadAllText(file));
                using var process = System.Diagnostics.Process.GetProcessById(info.pid);
                return process.ProcessName.StartsWith("csunitymcp", StringComparison.OrdinalIgnoreCase) ? info : null;
            }
            catch (Exception)
            {
                return null; // No such process, or the file is being written.
            }
        }

        void OnGUI()
        {
            EditorGUILayout.LabelField("Connection", EditorStyles.boldLabel);
            EditorGUILayout.LabelField("MCP server", server != null ? "Running, version " + server.version : "Not running for this project");
            EditorGUILayout.LabelField("Test add-on", "Ready");

            EditorGUILayout.Space();
            EditorGUILayout.LabelField("Versions", EditorStyles.boldLabel);
            EditorGUILayout.LabelField("Package", Updater.Package.version + (Updater.FromGit ? "" : " (local folder)"));
            EditorGUILayout.LabelField("Installed server", Updater.InstalledVersion ?? "Not installed");

            EditorGUILayout.Space();
            using (new EditorGUI.DisabledScope(Updater.Working || EditorApplication.isPlayingOrWillChangePlaymode))
            {
                if (GUILayout.Button("Check for updates"))
                    Updater.Check();
                if (Updater.UpdateAvailable)
                {
                    using (new EditorGUI.DisabledScope(!Updater.FromGit))
                        if (GUILayout.Button("Update to " + Updater.Latest))
                            Updater.Update();
                    if (!Updater.FromGit)
                        EditorGUILayout.HelpBox("This package is used from a local folder. Update that folder with git instead.", MessageType.Info);
                    else
                        EditorGUILayout.HelpBox("Unity will recompile scripts.", MessageType.None);
                }
                if (Updater.HasShippedExe && Updater.InstalledVersion != Updater.Package.version
                    && GUILayout.Button("Install server " + Updater.Package.version))
                    Updater.InstallServer();
            }
            if (Updater.InstalledVersion != null && GUILayout.Button("Copy MCP settings for this project"))
                EditorGUIUtility.systemCopyBuffer = Settings();
            if (Updater.Message != "")
                EditorGUILayout.HelpBox(Updater.Message, MessageType.None);
        }

        static string Settings()
        {
            string Quote(string path) => "\"" + Path.GetFullPath(path).Replace("\\", "\\\\") + "\"";
            return "{\n  \"mcpServers\": {\n    \"csunitymcp\": {\n      \"command\": " + Quote(Updater.InstalledExe)
                + ",\n      \"args\": [" + Quote(Path.Combine(Application.dataPath, "..")) + "]\n    }\n  }\n}\n";
        }
    }
}
