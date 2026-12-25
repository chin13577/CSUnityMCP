using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Threading;
using Unity.Collections;
using UnityEditor;
using UnityEditor.Media;
using UnityEngine;
using UnityEngine.Rendering;

namespace CSUnityMCP
{
    /// Makes a video of what the game draws, one picture for each frame that the
    /// Recorder asks for. The graphics card does it if one of its encoders works with
    /// ffmpeg at this very size, and otherwise the encoder that comes with Unity.
    [InitializeOnLoad]
    static class Video
    {
        [Serializable] internal class Spec
        {
            /// No path: no video. No program: ffmpeg was not found.
            public string path, program;
            /// Encoders to try in this order, and what ffmpeg needs for each.
            public string[] names = new string[0], options = new string[0];
            public int longest;
        }

        class Slot
        {
            public NativeArray<byte> data;
            public AsyncGPUReadbackRequest request;
            /// Noted when it arrives: a frame later Unity has forgotten it, and calls it failed.
            public bool there, failed;
            int asked;

            internal void Ask(RenderTexture from, TextureFormat format)
            {
                (there, failed) = (false, false);
                var mine = ++asked;
                request = AsyncGPUReadback.RequestIntoNativeArray(ref data, from, 0, format, r => Arrived(r, mine));
            }

            void Arrived(AsyncGPUReadbackRequest r, int which)
            {
                // Word of an earlier picture may still come after it was waited for.
                if (!there && which == asked)
                    (there, failed) = (true, r.hasError);
            }

            internal void Wait()
            {
                if (there)
                    return;
                request.WaitForCompletion();
                Arrived(request, asked);
            }
        }

        const int Slots = 3;

        static Spec spec;
        static GameObject host;
        static int fps, width, height, taken, missed;
        static bool wanted, brought;
        static double since, closing;
        static string problem;
        static Pipe pipe;
        /// Turns pictures into what ffmpeg is given.
        static Material converter;
        static MediaEncoder encoder;
        static Thread chooser;
        /// Which one works: an index, or one past the last for Unity's own. Set by the chooser.
        static volatile int chosen;
        static volatile string refused;
        /// What went wrong when ffmpeg passed the trial and then failed. It is not tried
        /// again after that, until Unity loads its scripts anew.
        static string broken;
        static readonly Queue<Slot> Coming = new Queue<Slot>();
        static readonly Stack<Slot> Free = new Stack<Slot>();
        static Slot last;

        static Video()
        {
            if (Application.isBatchMode)
                return;
            AssemblyReloadEvents.beforeAssemblyReload += Drop;
            EditorApplication.quitting += Drop;
        }

        internal static void Start(Spec what, int framesPerSecond)
        {
            Drop();
            (spec, fps, width, height, taken, missed) = (what, framesPerSecond, 0, 0, 0, 0);
            (wanted, brought, problem, chosen, refused) = (false, false, null, -1, null);
            (since, closing) = (EditorApplication.timeSinceStartup, 0);
            // Pictures can only be taken at the end of a frame, which only a coroutine
            // sees. It has to go on when the game loads another scene.
            host = new GameObject("csunitymcp video") { hideFlags = HideFlags.HideInHierarchy };
            UnityEngine.Object.DontDestroyOnLoad(host);
            host.AddComponent<UnityEngine.UI.LayoutElement>().StartCoroutine(Frames());
        }

        /// Whether pictures can be taken now. `why` tells if they never will.
        internal static bool Prepared(out string why)
        {
            if (problem == null && pipe == null && encoder == null && chosen >= 0)
                Open();
            why = problem;
            return problem == null && (pipe != null || encoder != null);
        }

        /// Asks for a picture of the frame that goes on now.
        internal static void Take()
        {
            if (wanted)
                Miss();
            wanted = true;
        }

        /// To be called while it goes on: Unity leaves out frames of a window that nobody looks at.
        internal static void Tick()
        {
            // Without a first picture, the Game view is probably closed or behind another tab.
            var bring = width == 0 && !brought && EditorApplication.timeSinceStartup - since > 3;
            brought |= bring;
            Pictures.Draw(bring);
        }

        static IEnumerator Frames()
        {
            var end = new WaitForEndOfFrame();
            while (true)
            {
                yield return end;
                try
                {
                    if (width == 0)
                        Choose();
                    else if (wanted)
                    {
                        wanted = false;
                        Capture();
                    }
                }
                catch (Exception e)
                {
                    problem ??= $"The video could not be made: {e.GetType().Name}: {e.Message}";
                }
            }
        }

        // ---- Which encoder

        static void Choose()
        {
            var scale = Mathf.Min(1, (float)spec.longest / Mathf.Max(Screen.width, Screen.height));
            // Encoders only take even sizes.
            width = Mathf.Max(2, Mathf.RoundToInt(Screen.width * scale / 2) * 2);
            height = Mathf.Max(2, Mathf.RoundToInt(Screen.height * scale / 2) * 2);
            // Trying takes about a second, so what works is remembered until Unity is closed.
            var known = SessionState.GetInt(Trial, -1);
            if (broken == null && known >= 0)
            {
                chosen = known;
                return;
            }
            var (what, earlier, input) = (spec, broken, $"-f lavfi -i color=black:s={width}x{height}:r={fps},format=nv12 -frames:v 3 ");
            chooser = new Thread(() =>
            {
                var why = new List<string>();
                if (earlier != null)
                    why.Add(earlier);
                else if (string.IsNullOrEmpty(what.program))
                    why.Add("ffmpeg is not installed");
                else if (!File.Exists(what.program))
                    why.Add("there is no " + what.program);
                for (var i = 0; why.Count == i && i < what.names.Length; i++)
                {
                    var error = Try(what.program, Quiet + input + what.options[i] + " -f null -");
                    if (error == null)
                    {
                        chosen = i;
                        return;
                    }
                    why.Add($"{what.names[i]}: {error}");
                }
                refused = string.Join("; ", why);
                chosen = what.names.Length;
            }) { IsBackground = true };
            chooser.Start();
        }

        static string Trial => $"csunitymcp video {width}x{height} {spec.program} {string.Join(" ", spec.options)}";
        const string Quiet = "-hide_banner -loglevel error -nostats ";

        static string Try(string program, string arguments)
        {
            try
            {
                using var process = new Pipe(program, arguments, 0);
                return process.Close(10000);
            }
            catch (Exception e)
            {
                return e.Message;
            }
        }

        static void Open()
        {
            var size = width * height * 4;
            if (chosen < spec.names.Length)
            {
                SessionState.SetInt(Trial, chosen);
                size = width * height * 3 / 2;
                converter = new Material(Shader.Find("Hidden/csunitymcp/Video")) { hideFlags = HideFlags.HideAndDontSave };
                converter.SetInteger("_Width", width);
                converter.SetInteger("_Height", height);
                pipe = new Pipe(spec.program, Quiet + $"-f rawvideo -pixel_format nv12 -video_size {width}x{height} -framerate {fps} -i - "
                    + spec.options[chosen] + $" -y \"{spec.path}\"", size);
            }
            else
            {
                var h264 = new H264EncoderAttributes { gopSize = (uint)fps * 2, numConsecutiveBFrames = 2, profile = VideoEncodingProfile.H264High };
                encoder = new MediaEncoder(spec.path, new VideoTrackEncoderAttributes(h264)
                {
                    frameRate = new MediaRational(fps), width = (uint)width, height = (uint)height, includeAlpha = false,
                    targetBitRate = (uint)Mathf.Clamp(width * height * (fps * 0.12f), 2e6f, 4e7f),
                });
            }
            for (var i = 0; i < Slots; i++)
                Free.Push(new Slot { data = new NativeArray<byte>(size, Allocator.Persistent, NativeArrayOptions.UninitializedMemory) });
        }

        // ---- The pictures

        static void Capture()
        {
            while (problem == null && Free.Count == 0)
                Collect(true);
            if (problem != null)
                return;
            var full = RenderTexture.GetTemporary(Screen.width, Screen.height, 0, RenderTextureFormat.ARGB32, RenderTextureReadWrite.sRGB);
            ScreenCapture.CaptureScreenshotIntoRenderTexture(full);
            full.filterMode = FilterMode.Bilinear;
            var small = RenderTexture.GetTemporary(width, height, 0, RenderTextureFormat.ARGB32, RenderTextureReadWrite.sRGB);
            // ffmpeg wants the top line first, and Unity's encoder the bottom one.
            if (SystemInfo.graphicsUVStartsAtTop == (pipe == null))
                Graphics.Blit(full, small, new Vector2(1, -1), new Vector2(0, 1));
            else
                Graphics.Blit(full, small);
            RenderTexture.ReleaseTemporary(full);
            var slot = Free.Pop();
            if (pipe != null)
            {
                var converted = RenderTexture.GetTemporary(width, height * 3 / 2, 0, RenderTextureFormat.R8, RenderTextureReadWrite.Linear);
                Graphics.Blit(small, converted, converter);
                slot.Ask(converted, TextureFormat.R8);
                RenderTexture.ReleaseTemporary(converted);
            }
            else
                slot.Ask(small, TextureFormat.RGBA32);
            RenderTexture.ReleaseTemporary(small);
            Coming.Enqueue(slot);
            taken++;
            Collect(false);
        }

        /// The picture before takes the place of one that Unity did not draw, so that
        /// the time of all others stays right.
        static void Miss()
        {
            missed++;
            while (problem == null && Coming.Count > 0)
                Collect(true);
            if (problem == null && last != null)
                Give(last);
        }

        /// Passes on pictures that have arrived from the graphics card, and with `wait` at least one.
        static void Collect(bool wait)
        {
            while (problem == null && Coming.Count > 0)
            {
                var slot = Coming.Peek();
                if (!slot.there && !wait)
                    return;
                slot.Wait();
                wait = false;
                Coming.Dequeue();
                if (slot.failed)
                    problem = "The graphics card did not hand over a picture, so there is no video.";
                else
                    Give(slot);
                // The last one is kept, see Miss.
                if (last != null)
                    Free.Push(last);
                last = slot;
            }
        }

        static void Give(Slot slot)
        {
            if (pipe != null)
                Failed(pipe.Write(slot.data));
            else if (!encoder.AddFrame(width, height, width * 4, TextureFormat.RGBA32, slot.data))
                problem = "Unity's video encoder did not take a picture, so there is no video.";
        }

        static void Failed(string why)
        {
            if (why == null)
                return;
            broken = why;
            SessionState.EraseInt(Trial);
            problem = $"There is no video: {why}. Call this again, and the encoder that comes with Unity is used.";
        }

        // ---- The end

        /// True once the file is complete, or `why` tells that there is none.
        internal static bool Finish(out string why, List<string> notes)
        {
            why = null;
            var now = EditorApplication.timeSinceStartup;
            if (closing == 0)
                closing = now;
            if (problem == null && taken + missed == 0 && !wanted)
                problem = "No picture was taken, so there is no video.";
            // The last frame is still being drawn.
            if (problem == null && wanted && EditorApplication.isPlaying && !EditorApplication.isPaused && now - closing < 1)
                return false;
            if (problem == null && wanted)
            {
                wanted = false;
                Miss();
            }
            while (problem == null && Coming.Count > 0)
                Collect(true);
            if (problem == null && pipe != null)
            {
                pipe.End();
                if (!pipe.Ended && now - closing < 60)
                    return false;
                Failed(pipe.Ended ? pipe.Error : "ffmpeg did not finish");
            }
            if (problem == null)
            {
                encoder?.Dispose();
                encoder = null;
                notes.Add($"{width}x{height} pixels, made by " + (chosen < spec.names.Length ? $"the graphics card: {spec.names[chosen]}."
                    : $"the encoder that comes with Unity, because no encoder of the graphics card can be used ({refused})."));
                if (missed > 0)
                    notes.Add($"NOT COMPLETE: Unity did not draw {missed} of {taken + missed} frames, as when the Game view is behind another tab. The picture before was used again for them, so the time is still right.");
            }
            why = problem;
            Drop();
            return true;
        }

        /// Leaves nothing behind, whatever state it is in.
        internal static void Drop()
        {
            if (host != null)
                UnityEngine.Object.DestroyImmediate(host);
            host = null;
            pipe?.Dispose();
            pipe = null;
            if (converter != null)
                UnityEngine.Object.DestroyImmediate(converter);
            converter = null;
            encoder?.Dispose();
            encoder = null;
            foreach (var slot in Coming)
            {
                slot.Wait();
                Free.Push(slot);
            }
            Coming.Clear();
            if (last != null)
                Free.Push(last);
            last = null;
            foreach (var slot in Free)
                slot.data.Dispose();
            Free.Clear();
            spec = null;
        }

        /// A running ffmpeg that takes pictures. A thread writes to it, because writing
        /// waits as long as ffmpeg does not read, and Unity must not stand still for that.
        class Pipe : IDisposable
        {
            const int Buffers = 3, Patience = 10000;

            readonly Process process;
            readonly Queue<byte[]> full = new Queue<byte[]>();
            readonly Stack<byte[]> free = new Stack<byte[]>();
            readonly List<string> said = new List<string>();
            bool end, ended;
            string error;

            internal Pipe(string program, string arguments, int size)
            {
                process = Process.Start(new ProcessStartInfo(program, arguments)
                {
                    UseShellExecute = false, CreateNoWindow = true, RedirectStandardInput = true, RedirectStandardError = true,
                });
                // Unread, a full buffer of messages would stop ffmpeg.
                process.ErrorDataReceived += (_, line) =>
                {
                    lock (said)
                        if (!string.IsNullOrWhiteSpace(line.Data) && said.Count < 20)
                            said.Add(line.Data.Trim());
                };
                process.BeginErrorReadLine();
                if (size == 0)
                    return;
                for (var i = 0; i < Buffers; i++)
                    free.Push(new byte[size]);
                new Thread(Work) { IsBackground = true }.Start();
            }

            internal bool Ended { get { lock (full) return ended; } }
            internal string Error { get { lock (full) return error; } }

            /// What went wrong, or null.
            internal string Write(NativeArray<byte> data)
            {
                byte[] bytes;
                lock (full)
                {
                    var until = DateTime.UtcNow.AddMilliseconds(Patience);
                    while (free.Count == 0 && error == null)
                        if (DateTime.UtcNow > until)
                            error = $"ffmpeg took no more pictures for {Patience / 1000} s";
                        else
                            Monitor.Wait(full, 100);
                    if (error != null)
                        return error;
                    bytes = free.Pop();
                }
                data.CopyTo(bytes);
                lock (full)
                {
                    full.Enqueue(bytes);
                    Monitor.PulseAll(full);
                }
                return null;
            }

            internal void End()
            {
                lock (full)
                {
                    end = true;
                    Monitor.PulseAll(full);
                }
            }

            void Work()
            {
                string wrong = null;
                try
                {
                    var into = process.StandardInput.BaseStream;
                    while (true)
                    {
                        byte[] bytes;
                        lock (full)
                        {
                            while (full.Count == 0 && !end && error == null)
                                Monitor.Wait(full);
                            if (full.Count == 0 || error != null)
                                break;
                            bytes = full.Dequeue();
                        }
                        into.Write(bytes, 0, bytes.Length);
                        lock (full)
                        {
                            free.Push(bytes);
                            Monitor.PulseAll(full);
                        }
                    }
                    wrong = Close(40000);
                }
                catch (Exception e)
                {
                    // ffmpeg is gone. Its own words tell more than the broken pipe.
                    wrong = Close(2000) ?? (e is IOException ? "it ended too early" : e.Message);
                }
                lock (full)
                {
                    if (wrong != null)
                        error ??= "ffmpeg failed: " + wrong;
                    ended = true;
                    Monitor.PulseAll(full);
                }
            }

            /// Lets it finish. Returns what went wrong, or null.
            internal string Close(int patience)
            {
                try { process.StandardInput.Close(); }
                catch (IOException) { /* it has ended already */ }
                if (!process.WaitForExit(patience))
                {
                    Kill();
                    return $"it did not end within {patience / 1000} s";
                }
                process.WaitForExit(); // for the rest of its messages
                lock (said)
                    return process.ExitCode == 0 ? null : said.Count > 0 ? string.Join(" ", said.GetRange(0, Math.Min(2, said.Count))) : $"it ended with code {process.ExitCode}";
            }

            void Kill()
            {
                try
                {
                    process.Kill();
                    // Until then it holds on to the file.
                    process.WaitForExit(3000);
                }
                catch (Exception e) when (e is InvalidOperationException || e is System.ComponentModel.Win32Exception) { /* it has ended */ }
            }

            public void Dispose()
            {
                lock (full)
                {
                    if (!ended)
                        error ??= "stopped";
                    Monitor.PulseAll(full);
                }
                Kill();
            }
        }
    }
}
