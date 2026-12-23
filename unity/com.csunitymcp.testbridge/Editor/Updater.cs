using System;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text.RegularExpressions;
using System.Threading.Tasks;
using UnityEditor;
using UnityEditor.PackageManager;
using UnityEngine;
using PackageInfo = UnityEditor.PackageManager.PackageInfo;

namespace CSUnityMCP
{
    /// Finds newer versions in git and installs them. Nothing here runs unless
    /// the user presses a button in the CSUnityMCP window.
    static class Updater
    {
        const string ExeName = "csunitymcp.exe";

        public static PackageInfo Package { get; private set; } = PackageInfo.FindForAssembly(typeof(Updater).Assembly);

        public static string Latest { get; private set; }
        public static string Message { get; private set; } = "";
        public static bool Working { get; private set; }

        /// Where MCP clients start the server from. It stays the same across updates.
        public static string InstalledExe => Path.Combine(DataFolder, "bin", ExeName);
        static string VersionFile => Path.Combine(DataFolder, "bin", "version.txt");
        static string DataFolder => Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "csunitymcp");
        static string ShippedExe => Path.Combine(Package.resolvedPath, "Server~", ExeName);

        public static string InstalledVersion =>
            File.Exists(InstalledExe) && File.Exists(VersionFile) ? File.ReadAllText(VersionFile).Trim() : null;
        public static bool HasShippedExe => File.Exists(ShippedExe);
        public static bool FromGit => Package.source == PackageSource.Git;

        public static bool UpdateAvailable =>
            Latest != null && Parse(Latest) > Parse(Package.version);

        static Version Parse(string text) =>
            Version.TryParse(text.TrimStart('v'), out var v) ? v : new Version(0, 0);

        public static async void Check()
        {
            if (Working)
                return;
            Working = true;
            Message = "Checking git...";
            try
            {
                var url = Package.repository.url;
                var (code, output, error) = await Task.Run(() => Git("ls-remote --tags --refs \"" + url + "\""));
                if (code != 0)
                {
                    Message = "Could not read the repository: " + error.Trim();
                    return;
                }
                Latest = Regex.Matches(output, @"refs/tags/v(\d+\.\d+\.\d+)\s*$", RegexOptions.Multiline)
                    .Select(m => m.Groups[1].Value)
                    .OrderByDescending(Parse)
                    .FirstOrDefault();
                Message = Latest == null ? "No version has been published yet."
                    : UpdateAvailable ? "Version " + Latest + " is available."
                    : "Up to date.";
            }
            catch (Exception e)
            {
                Message = "Could not run git: " + e.Message;
            }
            finally
            {
                Working = false;
            }
        }

        static (int, string, string) Git(string arguments)
        {
            var start = new ProcessStartInfo("git", arguments)
            {
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
            };
            // Fail instead of waiting for a password nobody can type.
            start.Environment["GIT_TERMINAL_PROMPT"] = "0";
            using var git = Process.Start(start);
            var error = git.StandardError.ReadToEndAsync();
            var output = git.StandardOutput.ReadToEnd();
            git.WaitForExit();
            return (git.ExitCode, output, error.Result);
        }

        public static void Update()
        {
            if (Working || !UpdateAvailable || !FromGit)
                return;
            Working = true;
            Message = "Installing " + Latest + "...";
            var request = Client.Add(Package.repository.url + "?path=/unity/" + Package.name + "#v" + Latest);
            EditorApplication.update += Wait;

            void Wait()
            {
                if (!request.IsCompleted)
                    return;
                EditorApplication.update -= Wait;
                Working = false;
                if (request.Status != StatusCode.Failure)
                {
                    // Not left for after a domain reload: there is none when the
                    // new version changes no C# code.
                    Package = request.Result;
                    InstallServer();
                    AssetDatabase.Refresh();
                    return;
                }
                Message = "Update failed: " + request.Error.message;
            }
        }

        /// Copies the server out of the package. A running copy cannot be
        /// overwritten but can be renamed, so sessions in progress keep working.
        public static void InstallServer()
        {
            try
            {
                var folder = Path.GetDirectoryName(InstalledExe);
                Directory.CreateDirectory(folder);
                foreach (var old in Directory.GetFiles(folder, ExeName + ".*.old"))
                {
                    try { File.Delete(old); }
                    catch (IOException) { } // still running
                    catch (UnauthorizedAccessException) { }
                }
                var fresh = InstalledExe + ".new";
                File.Copy(ShippedExe, fresh, true);
                if (File.Exists(InstalledExe))
                    File.Move(InstalledExe, InstalledExe + "." + DateTime.Now.Ticks + ".old");
                File.Move(fresh, InstalledExe);
                File.WriteAllText(VersionFile, Package.version);
                Message = "Server " + Package.version + " installed. New MCP sessions use it.";
            }
            catch (Exception e)
            {
                Message = "Could not install the server: " + e.Message;
            }
        }
    }
}
