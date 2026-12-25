using System;
using System.Collections;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Reflection;
using System.Text;
using UnityEditor;
using UnityEditor.Animations;
using UnityEngine;
using UnityEngine.LowLevel;
using UnityEngine.PlayerLoop;

namespace CSUnityMCP
{
    /// Lets game time go on by the same step in every frame, however long a frame
    /// really takes, so that two runs can be compared frame by frame.
    [InitializeOnLoad]
    static class GameClock
    {
        const string BeforeKey = "CSUnityMCP.CaptureBefore";

        // Scripts were loaded again before it had been put back.
        static GameClock()
        {
            if (!Application.isBatchMode)
                Release();
        }

        internal static void Fix(int fps)
        {
            if (SessionState.GetInt(BeforeKey, -1) < 0)
                SessionState.SetInt(BeforeKey, Time.captureFramerate);
            Time.captureFramerate = fps;
        }

        internal static void Release()
        {
            var before = SessionState.GetInt(BeforeKey, -1);
            if (before < 0)
                return;
            Time.captureFramerate = before;
            SessionState.EraseInt(BeforeKey);
        }
    }

    /// Writes down where objects of the running game are and what they do, in every
    /// frame, as a table with one row for each frame.
    static class Recorder
    {
        [Serializable] class Spec
        {
            public string[] objects = new string[0], values = new string[0];
            /// What sets off what is to be recorded, right after frame 0.
            public string click, file;
            /// There once nobody wants to wait any more.
            public string cancel;
            public int frames, fps, seed;
            public bool seeded;
            /// The code gets things ready first, and calls Record() when frame 0 is there.
            public bool waits;
            /// In real time, at most.
            public float seconds;
            public Video.Spec video;
        }

        class Column
        {
            public string name;
            public readonly List<string> cells = new List<string>();
        }

        class Track
        {
            public string key, path;
            public int since;
            public Transform at;
            public Animator animator;
            public object[] sources;
            public readonly Dictionary<string, Column> columns = new Dictionary<string, Column>();
        }

        const int MostTracks = 60, Settle = 2;

        static Spec spec;
        static Func<string, string> click;
        static int frame, settling;
        static double pausedSince;
        static bool ended, begun, called, filming;
        static string problem;
        static CodeRunner.Outcome outcome;
        static readonly List<string> Notes = new List<string>();
        static readonly List<Track> Tracks = new List<Track>();
        static readonly List<Column> Columns = new List<Column>();
        static readonly HashSet<Transform> Known = new HashSet<Transform>();
        static readonly Dictionary<AnimatorController, Dictionary<int, string>> States = new Dictionary<AnimatorController, Dictionary<int, string>>();

        internal static string TableFile => Path.Combine(TestBridge.Folder, "recording.csv");

        /// Why it cannot be done, or null.
        internal static string Start(string json, Func<string, string> onClick)
        {
            spec = JsonUtility.FromJson<Spec>(json);
            click = onClick;
            Tracks.Clear();
            Columns.Clear();
            Known.Clear();
            States.Clear();
            Notes.Clear();
            (frame, settling, pausedSince, ended, problem, outcome) = (0, Settle, -1, false, null, null);
            (begun, called) = (false, false);
            if (!Hook(true))
                return "The frames of this game cannot be followed: its player loop has no PostLateUpdate.";
            // Its first frames still have a length of their own.
            GameClock.Fix(spec.fps);
            filming = !string.IsNullOrEmpty(spec.video?.path);
            if (filming)
                Video.Start(spec.video, spec.fps);
            return null;
        }

        /// Has Unity call Sample in every frame, once scripts and animations are done with it.
        static bool Hook(bool on)
        {
            var loop = PlayerLoop.GetCurrentPlayerLoop();
            var found = false;
            for (var i = 0; loop.subSystemList != null && i < loop.subSystemList.Length; i++)
            {
                if (loop.subSystemList[i].type != typeof(PostLateUpdate))
                    continue;
                var inside = new List<PlayerLoopSystem>(loop.subSystemList[i].subSystemList);
                inside.RemoveAll(s => s.type == typeof(Recorder));
                if (on)
                    inside.Insert(0, new PlayerLoopSystem { type = typeof(Recorder), updateDelegate = Sample });
                loop.subSystemList[i].subSystemList = inside.ToArray();
                found = true;
            }
            if (found)
                PlayerLoop.SetPlayerLoop(loop);
            return found;
        }

        static void Sample()
        {
            if (spec == null || ended || !EditorApplication.isPlaying || settling-- > 0)
                return;
            try
            {
                if (filming && !Video.Prepared(out problem))
                {
                    ended = problem != null;
                    return;
                }
                if (spec.waits && !called && !Ready())
                    return;
                Find();
                Set(null, "time", Text((float)frame / spec.fps));
                foreach (var track in Tracks)
                    Write(track);
                if (filming)
                    Video.Take();
                if (frame == 0 && !spec.waits)
                    SetOff();
                else if (CodeRunner.Running)
                {
                    outcome = CodeRunner.Ended(spec.cancel);
                    ended = outcome != null;
                }
                ended |= ++frame > spec.frames || problem != null;
            }
            catch (Exception e)
            {
                problem = $"Recording failed in frame {frame}: {e.GetType().Name}: {e.Message}";
                ended = true;
            }
        }

        /// Whether the code has called Record() by now.
        static bool Ready()
        {
            if (!begun)
            {
                begun = true;
                CodeRunner.Start(spec.file, spec.seconds, () =>
                {
                    if (called)
                        return;
                    called = true;
                    if (spec.seeded)
                        UnityEngine.Random.InitState(spec.seed);
                });
            }
            outcome = CodeRunner.Ended(spec.cancel);
            if (outcome != null && (outcome.how != "returned" || !called))
            {
                ended = true;
                problem = (outcome.how == "threw" ? "The code failed" : outcome.how == "returned" ? "The code ended" : "The code was stopped")
                    + (called ? " in the very frame in which it called Record()" : " before it had called Record()") + ", so nothing was recorded.\n" + outcome.text;
            }
            return called && !ended;
        }

        static void SetOff()
        {
            if (spec.seeded)
                UnityEngine.Random.InitState(spec.seed);
            if (!string.IsNullOrEmpty(spec.click))
                problem = click(spec.click);
            if (problem != null || string.IsNullOrEmpty(spec.file))
                return;
            CodeRunner.Start(spec.file, spec.seconds);
            outcome = CodeRunner.Ended(spec.cancel);
            // Code that is already through has set something off, which goes on.
            ended = outcome != null && outcome.how != "returned";
        }

        /// True when it is over; `why` tells what went wrong.
        internal static bool Done(double waited, out string why, out CodeRunner.Outcome code, out List<string> notes)
        {
            (why, code, notes) = (null, null, Notes);
            if (spec == null)
            {
                why = "Unity reloaded its scripts before the recording was finished.";
                return true;
            }
            if (filming)
                Video.Tick();
            if (!ended)
            {
                var now = EditorApplication.timeSinceStartup;
                pausedSince = !EditorApplication.isPaused ? -1 : pausedSince < 0 ? now : pausedSince;
                if (!EditorApplication.isPlaying)
                    Notes.Add("The game was stopped before the recording was finished.");
                else if (File.Exists(spec.cancel))
                    problem = "The recording was cancelled, and nothing of it was kept.";
                else if (pausedSince >= 0 && now - pausedSince > 5)
                    Notes.Add("The game was paused, so the recording ends there. An error does that when Error Pause is on in Unity's console.");
                else if (waited > spec.seconds)
                    Notes.Add($"The recording was not finished within {spec.seconds} s.");
                else if (problem == null)
                    return false;
                ended = true;
                if (spec.waits && !called)
                    problem ??= "The code had not called Record() yet, so nothing was recorded. " + string.Join(" ", Notes);
            }
            Hook(false);
            GameClock.Release();
            if (CodeRunner.Running)
            {
                outcome = CodeRunner.Ended(spec.cancel, true);
                if (outcome == null)
                    return false;
            }
            if (filming && problem != null)
                Video.Drop();
            else if (filming && !Video.Finish(out problem, Notes))
                return false;
            why = problem;
            code = outcome;
            if (problem == null && spec.objects.Length > 0)
                Save();
            spec = null;
            return true;
        }

        internal static int Frames => frame;

        // ---- Finding the objects

        /// Looks in every frame, because what is of interest often appears only later.
        static void Find()
        {
            if (spec.objects.Length == 0)
                return;
            Dictionary<Transform, int> fresh = null;
            foreach (var t in UnityEngine.Object.FindObjectsByType<Transform>(FindObjectsInactive.Include, FindObjectsSortMode.None))
            {
                if (Known.Contains(t))
                    continue;
                Known.Add(t);
                var name = t.name;
                for (var i = 0; i < spec.objects.Length; i++)
                    if (Fits(t, name, spec.objects[i]))
                    {
                        (fresh ??= new Dictionary<Transform, int>())[t] = i;
                        break;
                    }
            }
            if (fresh == null)
                return;
            // Unity finds them in any order, but both runs have to number them alike.
            var list = new List<Transform>(fresh.Keys);
            var places = list.ConvertAll(Place).ToArray();
            var items = list.ToArray();
            Array.Sort(places, items, StringComparer.Ordinal);
            foreach (var t in items)
            {
                if (Tracks.Count >= MostTracks)
                {
                    if (!Notes.Exists(n => n.StartsWith("Only ")))
                        Notes.Add($"Only the first {MostTracks} objects were recorded; there are more with these names.");
                    return;
                }
                var want = spec.objects[fresh[t]];
                var same = Tracks.FindAll(k => k.key == want || k.key.StartsWith(want + "#")).Count;
                var track = new Track
                {
                    key = same == 0 ? want : $"{want}#{same + 1}", path = GameControl.PathOf(t), since = frame, at = t,
                    animator = t.GetComponentInChildren<Animator>(true), sources = new object[spec.values.Length],
                };
                Tracks.Add(track);
                Notes.Add($"{track.key}: {track.path}" + (frame == 0 ? "" : $", from frame {frame}"));
            }
        }

        const string Copy = "(Clone)";

        /// `want` is a path or the end of one. Copies count under the name of what was copied.
        static bool Fits(Transform t, string name, string want)
        {
            var leaf = want.Substring(want.LastIndexOf('/') + 1);
            if (name != leaf && name != leaf + Copy)
                return false;
            var path = "/" + GameControl.PathOf(t);
            return path.EndsWith("/" + want) || path.EndsWith("/" + want + Copy);
        }

        /// Where it stands in the hierarchy, in a form that can be sorted.
        static string Place(Transform t)
        {
            var place = "";
            for (; t != null; t = t.parent)
                place = t.GetSiblingIndex().ToString("D6") + "/" + place;
            return place;
        }

        // ---- What is written down

        static void Set(Track track, string what, string value)
        {
            Column column = null;
            if (track == null ? frame > 0 : track.columns.TryGetValue(what, out column))
                column ??= Columns[0];
            else
            {
                column = new Column { name = track == null ? what : track.key + "." + what };
                Columns.Add(column);
                track?.columns.Add(what, column);
            }
            while (column.cells.Count < frame)
                column.cells.Add("");
            column.cells.Add(value);
        }

        static void Write(Track track)
        {
            if (track.at == null)
            {
                Set(track, "active", "gone");
                return;
            }
            Set(track, "active", track.at.gameObject.activeInHierarchy ? "1" : "0");
            var place = track.at.position;
            Set(track, "x", Text(place.x));
            Set(track, "y", Text(place.y));
            Set(track, "z", Text(place.z));
            var a = track.animator;
            if (a != null && a.isActiveAndEnabled && a.runtimeAnimatorController != null)
                for (var layer = 0; layer < Mathf.Min(a.layerCount, 4); layer++)
                {
                    var suffix = layer == 0 ? "" : layer.ToString();
                    var state = a.GetCurrentAnimatorStateInfo(layer);
                    var text = StateName(a, layer, state.shortNameHash, false);
                    if (a.IsInTransition(layer))
                        text += " > " + StateName(a, layer, a.GetNextAnimatorStateInfo(layer).shortNameHash, true);
                    Set(track, "state" + suffix, text);
                    Set(track, "stateTime" + suffix, Text(state.normalizedTime));
                }
            for (var i = 0; i < spec.values.Length; i++)
                Set(track, spec.values[i], Value(track, i));
        }

        static string StateName(Animator a, int layer, int hash, bool next)
        {
            var from = a.runtimeAnimatorController;
            while (from is AnimatorOverrideController over)
                from = over.runtimeAnimatorController;
            if (from is AnimatorController controller)
            {
                if (!States.TryGetValue(controller, out var names))
                {
                    States[controller] = names = new Dictionary<int, string>();
                    foreach (var l in controller.layers)
                        if (l.stateMachine != null)
                            Collect(l.stateMachine, names);
                }
                if (names.TryGetValue(hash, out var name))
                    return name;
            }
            // One that came out of a bundle does not know the names of its states.
            var clips = next ? a.GetNextAnimatorClipInfo(layer) : a.GetCurrentAnimatorClipInfo(layer);
            return clips.Length > 0 && clips[0].clip != null ? "clip " + clips[0].clip.name : hash.ToString();
        }

        static void Collect(AnimatorStateMachine machine, Dictionary<int, string> names)
        {
            foreach (var s in machine.states)
                names[s.state.nameHash] = s.state.name;
            foreach (var m in machine.stateMachines)
                Collect(m.stateMachine, names);
        }

        const BindingFlags Any = BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic | BindingFlags.FlattenHierarchy;

        /// A value such as Health.current: the component on the object or in it, then its members.
        static string Value(Track track, int i)
        {
            var parts = spec.values[i].Split('.');
            if (track.sources[i] is UnityEngine.Object old && old == null)
                track.sources[i] = null;
            track.sources[i] ??= parts[0] == "GameObject" ? (object)track.at.gameObject
                : Array.Find(track.at.GetComponentsInChildren<Component>(true), c => c != null && c.GetType().Name == parts[0]);
            var value = track.sources[i];
            if (value == null)
                return "";
            for (var k = 1; k < parts.Length && value != null; k++)
            {
                FieldInfo field = null;
                PropertyInfo property = null;
                for (var type = value.GetType(); type != null && field == null && property == null; type = type.BaseType)
                {
                    field = type.GetField(parts[k], Any | BindingFlags.DeclaredOnly);
                    property = field == null ? type.GetProperty(parts[k], Any | BindingFlags.DeclaredOnly) : null;
                }
                if (field == null && property == null)
                {
                    problem = $"{value.GetType().Name} has no field or property {parts[k]}, which {spec.values[i]} asks for.";
                    return "";
                }
                try
                {
                    value = field != null ? field.GetValue(value) : property.GetValue(value);
                }
                catch (TargetInvocationException e)
                {
                    return "failed: " + e.InnerException?.GetType().Name;
                }
            }
            return Text(value);
        }

        static string Text(object value)
        {
            string All(params float[] v) => string.Join(" ", Array.ConvertAll(v, f => f.ToString("R", CultureInfo.InvariantCulture)));
            switch (value)
            {
                case null: return "null";
                case bool b: return b ? "1" : "0";
                case float f: return All(f);
                case double d: return d.ToString("R", CultureInfo.InvariantCulture);
                case Vector2 v: return All(v.x, v.y);
                case Vector3 v: return All(v.x, v.y, v.z);
                case Vector4 v: return All(v.x, v.y, v.z, v.w);
                case Quaternion q: return All(q.x, q.y, q.z, q.w);
                case Color c: return All(c.r, c.g, c.b, c.a);
                case UnityEngine.Object o: return o == null ? "null" : o.name;
                case string s: return s;
                case ICollection list: return list.Count + " items";
                default: return Convert.ToString(value, CultureInfo.InvariantCulture);
            }
        }

        static void Save()
        {
            foreach (var want in spec.objects)
                if (!Tracks.Exists(t => t.key == want))
                    Notes.Add($"NOT FOUND in any frame: {want}");
            foreach (var value in spec.values)
                if (Tracks.Count > 0 && Tracks.TrueForAll(t => !t.columns.TryGetValue(value, out var c) || c.cells.TrueForAll(v => v == "")))
                    Notes.Add($"NOT FOUND on any of the objects: {value}");
            string Cell(string s) => s.IndexOfAny(new[] { ',', '"', '\n', '\r' }) < 0 ? s : "\"" + s.Replace("\"", "\"\"") + "\"";
            using var file = new StreamWriter(TableFile, false, new UTF8Encoding(false));
            file.Write("frame," + string.Join(",", Columns.ConvertAll(c => Cell(c.name))) + "\n");
            for (var row = 0; row < frame; row++)
                file.Write(row + "," + string.Join(",", Columns.ConvertAll(c => row < c.cells.Count ? Cell(c.cells[row]) : "")) + "\n");
        }
    }
}
