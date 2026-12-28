using System;
using System.Collections;
using System.Collections.Generic;
using System.IO;
using System.Reflection;
using System.Text;
using UnityEditor;
using UnityEngine;
using UnityEngine.UI;

namespace CSUnityMCP
{
    /// Pictures of the Game view in several sizes, or of a moment as it passes,
    /// put together on one sheet; and the real sizes of UI objects.
    [InitializeOnLoad]
    static class Pictures
    {
        class Cell
        {
            public string label;
            public Texture2D picture;
        }

        static string Folder => Path.Combine(TestBridge.Folder, "pictures");
        internal static string SheetFile => Path.Combine(Folder, "sheet.jpg");

        static readonly List<Cell> Cells = new List<Cell>();
        static readonly List<string> Files = new List<string>();

        static Pictures()
        {
            // Scripts were loaded again before the size had been put back.
            if (!Headless.Unused)
                EditorApplication.delayCall += PutSizeBack;
        }

        static void Clear()
        {
            foreach (var c in Cells)
                UnityEngine.Object.DestroyImmediate(c.picture);
            Cells.Clear();
            Files.Clear();
            Directory.CreateDirectory(Folder);
            foreach (var file in Directory.GetFiles(Folder))
                File.Delete(file);
        }

        // ---- Several sizes

        const string SizeKey = "CSUnityMCP.GameViewSize";

        static List<Vector2Int> sizes;
        static int next;
        static double since;
        static bool asked;

        static Type ViewType => typeof(Editor).Assembly.GetType("UnityEditor.GameView");
        static PropertyInfo Selected => ViewType?.GetProperty("selectedSizeIndex", BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic);

        static UnityEngine.Object[] Views() => ViewType == null ? new UnityEngine.Object[0] : Resources.FindObjectsOfTypeAll(ViewType);

        static EditorWindow View()
        {
            var open = Views();
            return open.Length > 0 ? (EditorWindow)open[0] : null;
        }

        /// Kept while a Game view is open only for the pictures.
        const string OpenedKey = "CSUnityMCP.GameViewOpened";
        const string SimulatorKey = "CSUnityMCP.WasSimulator";

        static EditorWindow Simulator()
        {
            foreach (var w in Resources.FindObjectsOfTypeAll<EditorWindow>())
                if (w.GetType().Name == "SimulatorWindow")
                    return w;
            return null;
        }

        /// Brings the game to the front, in the Simulator if that is what the user has.
        internal static void ShowGame()
        {
            var simulator = View() == null ? Simulator() : null;
            if (simulator != null)
                simulator.Focus();
            else
                EditorApplication.ExecuteMenuItem("Window/General/Game");
        }

        const string OurSize = "csunitymcp";

        /// Takes our size out of the Game view's size menu. Unity keeps that menu
        /// on disk for all projects, and writes it when it adds a size.
        static void ForgetSize()
        {
            var type = typeof(Editor).Assembly.GetType("UnityEditor.GameViewSizes");
            var one = type.BaseType.GetProperty("instance", BindingFlags.Static | BindingFlags.Public).GetValue(null);
            var group = type.GetProperty("currentGroup").GetValue(one);
            var kind = group.GetType();
            var found = false;
            for (var i = (int)kind.GetMethod("GetTotalCount").Invoke(group, null) - 1; i >= (int)kind.GetMethod("GetBuiltinCount").Invoke(group, null); i--)
            {
                var size = kind.GetMethod("GetGameViewSize").Invoke(group, new object[] { i });
                if ((string)size.GetType().GetProperty("baseText").GetValue(size) is var named && named != OurSize && !(Headless.On && named.StartsWith(OurSize)))
                    continue;
                kind.GetMethod("RemoveCustomSize").Invoke(group, new object[] { i });
                found = true;
            }
            if (found)
                type.GetMethod("SaveToHDD").Invoke(one, null);
        }

        /// Why it cannot be done, or null.
        internal static string StartSizes(string list)
        {
            Clear();
            sizes = new List<Vector2Int>();
            foreach (var item in list.Split(','))
            {
                var parts = item.Split('x');
                sizes.Add(new Vector2Int(int.Parse(parts[0]), int.Parse(parts[1])));
            }
            // The Simulator has the size of its device, so a Game view is needed.
            SessionState.SetBool(SimulatorKey, PlayModeWindow.GetViewType() == PlayModeWindow.PlayModeViewTypes.SimulatorView);
            if (View() == null)
            {
                EditorApplication.ExecuteMenuItem("Window/General/Game");
                SessionState.SetBool(OpenedKey, View() != null);
            }
            var view = View();
            if (view != null)
                view.Focus();
            var able = view != null && Selected != null;
            try
            {
                // Tried before anything is added.
                if (able)
                    ForgetSize();
            }
            catch (Exception)
            {
                able = false;
            }
            if (!able)
            {
                PutViewBack();
                return "The size of the Game view cannot be changed and put back in this version of Unity.";
            }
            SessionState.SetString(SizeKey, string.Join(",", Array.ConvertAll(Views(), v => Selected.GetValue(v).ToString())));
            next = -1;
            try
            {
                Advance();
            }
            catch (Exception)
            {
                PutSizeBack();
                throw;
            }
            return null;
        }

        static void Advance()
        {
            next++;
            since = EditorApplication.timeSinceStartup;
            asked = false;
            if (next < sizes.Count)
                PlayModeWindow.SetCustomRenderingResolution((uint)sizes[next].x, (uint)sizes[next].y, OurSize);
        }

        internal static void PutSizeBack()
        {
            var kept = SessionState.GetString(SizeKey, "");
            if (kept == "")
                return;
            SessionState.EraseString(SizeKey);
            var indices = kept.Split(',');
            var views = Views();
            for (var i = 0; i < views.Length && i < indices.Length; i++)
                Selected.SetValue(views[i], int.Parse(indices[i]));
            ForgetSize();
            foreach (EditorWindow view in views)
                view.Repaint();
            PutViewBack();
            Headless.ShowGame();
        }

        static void PutViewBack()
        {
            var view = View();
            if (SessionState.GetBool(OpenedKey, false) && view != null)
                view.Close();
            SessionState.EraseBool(OpenedKey);
            var simulator = SessionState.GetBool(SimulatorKey, false) ? Simulator() : null;
            SessionState.EraseBool(SimulatorKey);
            if (simulator != null)
                simulator.Focus();
        }

        /// Goes on with the sizes. True when done; `problem` tells why not.
        internal static bool Sizes(out string problem)
        {
            problem = null;
            if (sizes == null)
            {
                problem = "Unity reloaded its scripts before the pictures were finished.";
                return true;
            }
            var waited = EditorApplication.timeSinceStartup - since;
            if (!EditorApplication.isPlaying)
            {
                EditorApplication.QueuePlayerLoopUpdate();
                UnityEditorInternal.InternalEditorUtility.RepaintAllViews();
            }
            var size = sizes[next];
            var file = Path.Combine(Folder, $"{next + 1}-{size.x}x{size.y}.png");
            if (!asked)
            {
                // Layouts and scripts that follow the screen size need a few frames.
                if (waited < 0.7)
                    return false;
                ScreenCapture.CaptureScreenshot(file);
                asked = true;
                return false;
            }
            byte[] bytes = null;
            try
            {
                if (File.Exists(file))
                    bytes = File.ReadAllBytes(file);
            }
            catch (IOException)
            {
                // Still being written.
            }
            if (bytes != null)
            {
                var picture = new Texture2D(2, 2);
                if (picture.LoadImage(bytes) && picture.width >= 16)
                {
                    if (picture.width != size.x || picture.height != size.y)
                        problem = $"Unity drew {picture.width}x{picture.height} instead of {size.x}x{size.y}.";
                    Cells.Add(new Cell { label = $"{size.x}x{size.y}", picture = picture });
                    Files.Add(file);
                    Advance();
                    return problem != null || next >= sizes.Count;
                }
                UnityEngine.Object.DestroyImmediate(picture);
            }
            if (waited > 10)
                problem = EditorApplication.isPaused ? "The game is paused, and Unity does not draw a new picture then."
                    : $"Unity did not deliver a picture in {size.x}x{size.y}.";
            return problem != null;
        }

        // ---- A moment as it passes

        static readonly List<KeyValuePair<float, RenderTexture>> Shots = new List<KeyValuePair<float, RenderTexture>>();
        static bool filming;
        /// Tells a film that was given up, but may still get its turn, from the current one.
        static int film;
        static string filmProblem;
        static bool brought;

        /// `act` runs right before the first picture and returns what went wrong, or null.
        /// With `fps`, time is that of the game, which then goes on by the same step in
        /// every frame; without it, real time.
        internal static string StartFilm(int count, float seconds, int fps, Func<string> act)
        {
            Clear();
            MonoBehaviour host = null;
            // The pictures have to be taken at the end of a frame, which only a
            // coroutine of the game sees.
            foreach (var m in UnityEngine.Object.FindObjectsByType<MonoBehaviour>(FindObjectsSortMode.None))
                if (m.isActiveAndEnabled && (host == null || m is UnityEngine.EventSystems.EventSystem))
                    host = m;
            if (host == null)
                return "No script is active in this scene, so the pictures cannot be timed.";
            DropShots();
            film++;
            filming = true;
            filmProblem = null;
            brought = false;
            since = EditorApplication.timeSinceStartup;
            if (fps > 0)
                GameClock.Fix(fps);
            host.StartCoroutine(Film(film, count, seconds, fps, act));
            return null;
        }

        static void DropShots()
        {
            foreach (var shot in Shots)
                RenderTexture.ReleaseTemporary(shot.Value);
            Shots.Clear();
        }

        static IEnumerator Film(int mine, int count, float seconds, int fps, Func<string> act)
        {
            var end = new WaitForEndOfFrame();
            int width = Screen.width, height = Screen.height;
            var scale = CellScale(count, width, height);
            int w = Mathf.Max(1, Mathf.RoundToInt(width * scale)), h = Mathf.Max(1, Mathf.RoundToInt(height * scale));
            yield return end;
            if (fps > 0)
                yield return end; // the first frame still has a length of its own
            if (!filming || mine != film)
                yield break;
            filmProblem = act?.Invoke();
            var start = Time.realtimeSinceStartup;
            var first = Time.frameCount;
            var step = count > 1 ? seconds / (count - 1) : 0;
            for (var due = 0f; filmProblem == null && Shots.Count < count;)
            {
                yield return end;
                if (!filming || mine != film)
                    yield break;
                var now = fps > 0 ? (float)(Time.frameCount - first) / fps : Time.realtimeSinceStartup - start;
                if (now < due - 0.0001f)
                    continue;
                var full = RenderTexture.GetTemporary(width, height, 0, RenderTextureFormat.ARGB32, RenderTextureReadWrite.sRGB);
                ScreenCapture.CaptureScreenshotIntoRenderTexture(full);
                var small = RenderTexture.GetTemporary(w, h, 0, RenderTextureFormat.ARGB32, RenderTextureReadWrite.sRGB);
                full.filterMode = FilterMode.Bilinear;
                if (SystemInfo.graphicsUVStartsAtTop)
                    Graphics.Blit(full, small, new Vector2(1, -1), new Vector2(0, 1));
                else
                    Graphics.Blit(full, small);
                RenderTexture.ReleaseTemporary(full);
                Shots.Add(new KeyValuePair<float, RenderTexture>(now, small));
                due = fps > 0 ? step * Shots.Count : Mathf.Max(due + step, now + step / 2);
                if (now >= seconds - 0.0001f && Shots.Count > 1)
                    break;
            }
            // Only read now, because reading would slow the game down meanwhile.
            foreach (var shot in Shots)
                Cells.Add(new Cell { label = shot.Key.ToString("0.000", System.Globalization.CultureInfo.InvariantCulture) + "s", picture = Read(shot.Value) });
            DropShots();
            filming = false;
        }

        internal static bool FilmDone(float seconds, out string problem)
        {
            problem = filmProblem;
            if (!filming)
            {
                GameClock.Release();
                if (problem == null && Cells.Count == 0)
                    problem = "Unity reloaded its scripts before the pictures were finished.";
                return true;
            }
            // The Game view is probably closed or behind another tab.
            var bring = Shots.Count == 0 && !brought && EditorApplication.timeSinceStartup - since > 3;
            brought |= bring;
            Draw(bring);
            if (EditorApplication.isPlaying && EditorApplication.timeSinceStartup - since < seconds + 10)
                return false;
            filming = false;
            DropShots();
            GameClock.Release();
            problem = "The pictures were not finished. The scene may have changed meanwhile, or the game was stopped or paused.";
            return true;
        }

        /// Unity leaves out frames of a window that nobody looks at.
        internal static void Draw(bool bring)
        {
            var view = PlayModeWindow.GetViewType() == PlayModeWindow.PlayModeViewTypes.SimulatorView ? Simulator() : View();
            if (view != null)
                view.Repaint();
            if (bring)
                ShowGame();
        }

        static Texture2D Read(RenderTexture from)
        {
            var active = RenderTexture.active;
            RenderTexture.active = from;
            var to = new Texture2D(from.width, from.height, TextureFormat.RGBA32, false);
            to.ReadPixels(new Rect(0, 0, from.width, from.height), 0, 0);
            to.Apply();
            RenderTexture.active = active;
            return to;
        }

        // ---- The sheet

        const int SheetSide = 1568, Gap = 8, LabelHeight = 22;

        static float CellScale(int count, int width, int height)
        {
            var best = 0f;
            for (var columns = 1; columns <= count; columns++)
            {
                var rows = (count + columns - 1) / columns;
                best = Mathf.Max(best, Mathf.Min((float)(SheetSide - Gap * (columns + 1)) / (columns * width),
                    (float)(SheetSide - (Gap + LabelHeight) * rows - Gap) / (rows * height)));
            }
            return Mathf.Clamp(best, 0.01f, 1);
        }

        /// Writes the sheet and returns the files it was made from.
        internal static List<string> Finish(out int count)
        {
            count = Cells.Count;
            if (count == 0)
                return Files;
            int widest = 1, tallest = 1;
            foreach (var c in Cells)
            {
                widest = Mathf.Max(widest, c.picture.width);
                tallest = Mathf.Max(tallest, c.picture.height);
            }
            var scale = CellScale(count, widest, tallest);
            int cellW = Mathf.Max(100, Mathf.RoundToInt(widest * scale)), cellH = Mathf.RoundToInt(tallest * scale);
            var columns = Mathf.Clamp((SheetSide - Gap) / (cellW + Gap), 1, count);
            var rows = (count + columns - 1) / columns;
            int sheetW = columns * (cellW + Gap) + Gap, sheetH = rows * (cellH + LabelHeight + Gap) + Gap;
            var sheet = new Texture2D(sheetW, sheetH, TextureFormat.RGBA32, false);
            var pixels = new Color32[sheetW * sheetH];
            for (var i = 0; i < pixels.Length; i++)
                pixels[i] = new Color32(40, 40, 40, 255);
            for (var i = 0; i < count; i++)
            {
                var picture = Cells[i].picture;
                int w = Mathf.Max(1, Mathf.RoundToInt(picture.width * scale)), h = Mathf.Max(1, Mathf.RoundToInt(picture.height * scale));
                var target = RenderTexture.GetTemporary(w, h, 0, RenderTextureFormat.ARGB32, RenderTextureReadWrite.sRGB);
                picture.filterMode = FilterMode.Bilinear;
                Graphics.Blit(picture, target);
                var small = Read(target);
                RenderTexture.ReleaseTemporary(target);
                int left = Gap + i % columns * (cellW + Gap), top = Gap + i / columns * (cellH + LabelHeight + Gap);
                Write(Cells[i].label, pixels, sheetW, sheetH, left, top + 3);
                var from = small.GetPixels32();
                for (var y = 0; y < h; y++)
                    Array.Copy(from, y * w, pixels, (sheetH - top - LabelHeight - h + y) * sheetW + left, w);
                UnityEngine.Object.DestroyImmediate(small);
            }
            for (var i = 0; i < pixels.Length; i++)
                pixels[i].a = 255;
            sheet.SetPixels32(pixels);
            File.WriteAllBytes(SheetFile, sheet.EncodeToJPG(90));
            UnityEngine.Object.DestroyImmediate(sheet);
            foreach (var c in Cells)
                UnityEngine.Object.DestroyImmediate(c.picture);
            Cells.Clear();
            return new List<string>(Files);
        }

        /// Three by five dots for each letter, from the top left.
        static readonly Dictionary<char, string> Letters = new Dictionary<char, string>
        {
            { '0', "111101101101111" }, { '1', "010110010010111" }, { '2', "111001111100111" }, { '3', "111001111001111" },
            { '4', "101101111001001" }, { '5', "111100111001111" }, { '6', "111100111101111" }, { '7', "111001001001001" },
            { '8', "111101111101111" }, { '9', "111101111001111" }, { 'x', "000101010101000" }, { '.', "000000000000010" },
            { 's', "011100010001110" },
        };

        static void Write(string text, Color32[] pixels, int width, int height, int left, int top)
        {
            const int Dot = 3;
            foreach (var letter in text)
            {
                var dots = Letters[letter];
                for (var i = 0; i < 15 * Dot * Dot; i++)
                {
                    int x = i % (3 * Dot), y = i / (3 * Dot);
                    if (dots[y / Dot * 3 + x / Dot] == '1' && left + x < width)
                        pixels[(height - 1 - top - y) * width + left + x] = new Color32(255, 255, 255, 255);
                }
                left += 4 * Dot;
            }
        }

        // ---- Real sizes

        /// What of a sprite is not transparent, from 0 to 1, and whether nothing of it is.
        struct Paint
        {
            public Rect part;
            public bool solid;
        }

        static readonly Dictionary<Sprite, Paint> Visible = new Dictionary<Sprite, Paint>();

        /// UI objects by path or the end of one; those that are switched on, if there are any.
        internal static List<RectTransform> Named(string target)
        {
            var all = new List<KeyValuePair<string, RectTransform>>();
            foreach (var r in UnityEngine.Object.FindObjectsByType<RectTransform>(FindObjectsInactive.Include, FindObjectsSortMode.None))
                all.Add(new KeyValuePair<string, RectTransform>(GameControl.PathOf(r), r));
            var hits = all.FindAll(a => a.Key == target);
            if (hits.Count == 0)
                hits = all.FindAll(a => ("/" + a.Key).EndsWith("/" + target));
            var on = hits.FindAll(a => a.Value.gameObject.activeInHierarchy);
            if (on.Count > 0)
                hits = on;
            hits.Sort((a, b) => string.CompareOrdinal(a.Key, b.Key));
            return hits.ConvertAll(a => a.Value);
        }

        /// Sizes of an object and what is in it, or why not in `problem`. `causes`
        /// tells csunitymcp which stored values keep parts of it from being seen.
        internal static string Measure(string target, List<string> causes, out string problem)
        {
            problem = null;
            Visible.Clear();
            // Several of one name, such as the rows of a list, are all of interest.
            var hits = Named(target);
            if (hits.Count == 0)
            {
                problem = $"No UI object is called \"{target}\" in the open scenes.";
                return null;
            }
            Canvas.ForceUpdateCanvases();
            var text = new StringBuilder("Units: left, top, width x height in the root canvas, from its top left. Pixels: the same in the Game view, "
                + N(Handles.GetMainGameViewSize().x) + "x" + N(Handles.GetMainGameViewSize().y) + ".\n");
            var lines = 0;
            var told = new HashSet<string>();
            var lid = default(KeyValuePair<Graphic, Rect>);
            foreach (var hit in hits)
                foreach (var r in hit.GetComponentsInChildren<RectTransform>(true))
                    if (++lines <= 80)
                        Line(r, text, told, causes, ref lid);
            if (lines > 80)
                text.Append($"... {lines - 80} more; name an object further down\n");
            return text.ToString();
        }

        static string N(float f) => (Mathf.Abs(f) < 0.05f ? 0 : f).ToString("0.#", System.Globalization.CultureInfo.InvariantCulture);
        static string At(Rect r) => $"{N(r.x)}, {N(r.y)}, {N(r.width)} x {N(r.height)}";
        static string Pair(Vector2 v) => "(" + v.x.ToString("0.###", System.Globalization.CultureInfo.InvariantCulture) + ", " + v.y.ToString("0.###", System.Globalization.CultureInfo.InvariantCulture) + ")";

        static void Line(RectTransform r, StringBuilder text, HashSet<string> told, List<string> causes, ref KeyValuePair<Graphic, Rect> lid)
        {
            var canvas = r.GetComponentInParent<Canvas>(true);
            text.Append(GameControl.PathOf(r)).Append('\n');
            var cause = Hidden(r, ref lid);
            if (cause != null)
            {
                // The whole story once; what is in the same object only points at it.
                var first = told.Add(GameControl.PathOf(cause.at) + cause.text);
                text.Append("  NOT SEEN: ").Append(cause.Tell(r, first)).Append('\n');
                if (first && cause.fields.Length > 0 && cause.Stored() is string stored && !causes.Contains(stored))
                    causes.Add(stored);
            }
            else if (r.GetComponentInChildren<Graphic>(true) == null && r.GetComponentInChildren<Renderer>(true) == null)
                text.Append("  nothing to see: neither it nor anything in it has a picture or text\n");
            if (canvas == null)
            {
                text.Append("  not in a canvas, so its size is not worked out\n");
                return;
            }
            var root = canvas.rootCanvas;
            text.Append($"  units {At(InCanvas(r, r.rect, root))}  pixels {At(InPixels(r, r.rect, canvas))}  anchors {Pair(r.anchorMin)}-{Pair(r.anchorMax)} pivot {Pair(r.pivot)}\n");
            var image = r.GetComponent<Image>();
            if (image != null && image.sprite != null)
            {
                var sprite = image.overrideSprite;
                text.Append($"  image {sprite.name}, {N(sprite.rect.width)} x {N(sprite.rect.height)}");
                if (image.type != Image.Type.Simple)
                    text.Append($", {image.type}; its visible part is not worked out\n");
                else if (!Bounds(sprite, out var paint))
                    text.Append("; its visible part cannot be read\n");
                else if (paint.part.width <= 0)
                    text.Append("; completely transparent\n");
                else
                {
                    var part = paint.part;
                    var drawn = r.rect;
                    if (image.preserveAspect)
                    {
                        var scale = Mathf.Min(drawn.width / sprite.rect.width, drawn.height / sprite.rect.height);
                        var size = sprite.rect.size * scale;
                        drawn = new Rect(drawn.position + Vector2.Scale(drawn.size - size, r.pivot), size);
                    }
                    var seen = new Rect(drawn.x + part.x * drawn.width, drawn.y + part.y * drawn.height, part.width * drawn.width, part.height * drawn.height);
                    text.Append($"; visible without its transparent border: units {At(InCanvas(r, seen, root))}  pixels {At(InPixels(r, seen, canvas))}  ({Mathf.RoundToInt(100 * seen.width / r.rect.width)}% x {Mathf.RoundToInt(100 * seen.height / r.rect.height)}% of the object)\n");
                }
            }
            var label = r.GetComponent<TMPro.TMP_Text>();
            if (label != null && r.gameObject.activeInHierarchy && label.text != "" && LettersOf(label) > 0)
            {
                var b = label.textBounds;
                text.Append($"  text size {N(label.fontSize)}, drawn {N(b.size.x)} x {N(b.size.y)} in its own units{(label.isTextOverflowing ? ", DOES NOT FIT" : "")}\n");
            }
        }

        // ---- Why something cannot be seen

        /// What keeps an object from being seen, and the object that is to blame.
        internal class Cause
        {
            public Transform at;
            /// Goes on after the name of that object; `more` is left out when it was told before.
            public string text, more = "";
            /// The component and the stored fields that hold the cause, if any do.
            public Component component;
            public string[] fields = new string[0];
            /// Has no area, so nobody could hit it either. Or is faded out, which may pass.
            public bool flat, faded;

            public string Tell(Transform asked, bool all = true) =>
                (at == asked ? "it " : GameControl.PathOf(at) + " ") + text + (all ? more : "");

            /// Scene, object, component, and each field with its value now.
            public string Stored()
            {
                var o = component != null ? component : (UnityEngine.Object)at.gameObject;
                var parts = new List<string> { at.gameObject.scene.path, GameControl.PathOf(at), o.GetType().Name };
                var now = new SerializedObject(o);
                foreach (var field in fields)
                    parts.Add(field + "=" + Numbers(now.FindProperty(field)));
                return string.Join("\t", parts);
            }

            static string Numbers(SerializedProperty p)
            {
                string All(params float[] v) => string.Join(" ", Array.ConvertAll(v, f => f.ToString("R", System.Globalization.CultureInfo.InvariantCulture)));
                switch (p?.propertyType)
                {
                    case SerializedPropertyType.Boolean: return p.boolValue ? "1" : "0";
                    case SerializedPropertyType.Float: return All(p.floatValue);
                    case SerializedPropertyType.Vector2: return All(p.vector2Value.x, p.vector2Value.y);
                    case SerializedPropertyType.Vector3: return All(p.vector3Value.x, p.vector3Value.y, p.vector3Value.z);
                    case SerializedPropertyType.Color: return All(p.colorValue.r, p.colorValue.g, p.colorValue.b, p.colorValue.a);
                    default: return "";
                }
            }
        }

        const float Tiny = 0.01f;
        /// Half of the faintest step a screen can show. Less than this becomes nothing.
        const float Faint = 0.5f / 255;

        static Cause Is(Transform at, string text, Component component = null, params string[] fields) =>
            new Cause { at = at, text = text, component = component, fields = fields };

        /// The first thing found that keeps an object from being seen, or null. Only
        /// looks. Whether something else lies in front of it is up to Hidden.
        internal static Cause Unseen(RectTransform r) => Unseen(r, out _);

        /// The same, also when another picture is certain to be drawn over all of it.
        /// `lid` is the picture found last, which often covers the next object as well.
        internal static Cause Hidden(RectTransform r, ref KeyValuePair<Graphic, Rect> lid) =>
            Unseen(r, out var seen) ?? (seen.width > 0 && r.TryGetComponent(out Graphic graphic) ? Covered(graphic, seen, ref lid) : null);

        /// `seen`: where in the Game view it is, without what is cut off. Empty when
        /// that is not known.
        static Cause Unseen(RectTransform r, out Rect seen)
        {
            seen = default;
            for (Transform t = r; t != null; t = t.parent)
                if (!t.gameObject.activeSelf)
                    return Is(t, "is switched off", null, "m_IsActive");
            var canvas = r.GetComponentInParent<Canvas>();
            if (canvas == null)
                return InWorld(r);
            for (Transform t = r; t != null; t = t.parent)
            {
                var drawsItself = t.TryGetComponent(out Canvas c);
                if (drawsItself && !c.enabled)
                    return Is(t, "has its Canvas switched off", c, "m_Enabled");
                // Unity itself sets the scale of the outermost canvas.
                if ((t.localScale.x == 0 || t.localScale.y == 0) && !(drawsItself && c.isRootCanvas))
                {
                    var cause = Is(t, "has scale " + Pair(t.localScale), t, "m_LocalScale");
                    cause.flat = true;
                    return cause;
                }
            }
            for (Transform t = r; t != null; t = t.parent)
            {
                if (!t.TryGetComponent(out CanvasGroup group) || !group.enabled)
                    continue;
                if (group.alpha < Faint)
                {
                    var cause = Is(t, "is faded out by its CanvasGroup, whose alpha is 0", group, "m_Alpha");
                    cause.faded = true;
                    return cause;
                }
                if (group.ignoreParentGroups)
                    break;
            }
            // An object without a picture or text of its own only holds others.
            if (!r.TryGetComponent(out Graphic graphic))
                return null;
            return Unpainted(r, graphic) ?? Outside(r, graphic, canvas, out seen)
                ?? (EditorApplication.isPlaying && graphic.depth < 0 ? Is(r, "has not been drawn by its canvas yet, for a reason that is not known here") : null);
        }

        /// The same for what is in no canvas. Only 3D text can be seen there: it has a
        /// renderer of its own.
        static Cause InWorld(RectTransform r)
        {
            r.TryGetComponent(out Graphic graphic);
            if (!r.TryGetComponent(out Renderer skin))
                return graphic == null ? null : Is(r, "is not in a canvas, and nothing else draws it");
            if (!skin.enabled)
                return Is(r, $"has its {skin.GetType().Name} switched off", skin, "m_Enabled");
            var cause = graphic == null ? null : Unpainted(r, graphic);
            if (cause != null)
                return cause;
            foreach (var camera in Camera.allCameras)
                if (Draws(camera, r.gameObject.layer) && GeometryUtility.TestPlanesAABB(GeometryUtility.CalculateFrustumPlanes(camera), skin.bounds))
                    return null;
            return Is(r, "is in the view of no camera that is on");
        }

        /// Why the picture or text of an object that is switched on shows nothing.
        static Cause Unpainted(RectTransform r, Graphic graphic)
        {
            var kind = graphic.GetType().Name;
            var label = graphic as TMPro.TMP_Text;
            var plain = graphic as Text;
            if (!graphic.enabled)
                return Is(r, $"has its {kind} switched off", graphic, "m_Enabled");
            if (label != null && string.IsNullOrWhiteSpace(label.text) || plain != null && string.IsNullOrWhiteSpace(plain.text))
                return Is(r, "has an empty text", graphic, label != null ? "m_text" : "m_Text");
            if (graphic.color.a < Faint)
                return Is(r, $"is completely transparent: the colour of its {kind} has alpha 0", graphic, label != null ? "m_fontColor" : "m_Color");
            if (Fade(graphic) < Faint)
            {
                var cause = Is(r, "was faded out while running, by the colours of its button or by a script");
                cause.faded = true;
                return cause;
            }
            if (graphic is Image image && image.sprite != null && image.type == Image.Type.Filled && image.fillAmount <= 0)
                return Is(r, "is an Image that is filled to 0", graphic, "m_FillAmount");
            if (r.TryGetComponent(out Mask mask) && mask.enabled && !mask.showMaskGraphic)
                return Is(r, "is only the shape of a mask and not drawn itself");
            // Text can run over the edges of a flat object, so what counts are its letters.
            var letters = label != null ? LettersOf(label) : plain != null ? plain.cachedTextGenerator.characterCountVisible : -1;
            var flat = r.rect.height <= Tiny ? 1 : r.rect.width <= Tiny ? 0 : -1;
            if (flat >= 0 && letters <= 0)
                return Flat(r, flat);
            if ((label != null || plain != null) && letters <= 0)
                return Is(r, "has a text of which no letter fits into it");
            return null;
        }

        /// How strongly a button or a script lets something be drawn just now, from 0 to 1.
        internal static float Fade(Graphic graphic) => graphic.TryGetComponent(out CanvasRenderer skin) ? skin.GetAlpha() : 1; // 3D text has none

        /// How many letters of a text are drawn.
        static int LettersOf(TMPro.TMP_Text label)
        {
            var info = label.textInfo;
            var count = 0;
            for (var i = 0; info != null && i < info.characterCount && i < info.characterInfo.Length; i++)
                count += info.characterInfo[i].isVisible ? 1 : 0;
            return count;
        }

        /// An object without width (axis 0) or height (axis 1).
        static Cause Flat(RectTransform r, int axis)
        {
            // What is stretched over a flat object is flat because of that one.
            while (r.anchorMax[axis] - r.anchorMin[axis] > 0.0001f && r.parent is RectTransform p && p.rect.size[axis] <= Tiny)
                r = p;
            string side = axis == 0 ? "width" : "height", part = axis == 0 ? "x" : "y";
            var cause = Is(r, $"has {side} {N(r.rect.size[axis])}");
            cause.flat = true;
            if (r.drivenByObject is Component driver && driver != null)
            {
                cause.more = $", which the {driver.GetType().Name} of {GameControl.PathOf(driver.transform)} gives it";
                return cause;
            }
            float from = r.anchorMin[axis], to = r.anchorMax[axis];
            cause.more = Mathf.Abs(to - from) < 0.0001f
                ? $". Both its anchors have {part} {from:0.###}, so its {side} is only m_SizeDelta.{part}, and that is {N(r.sizeDelta[axis])}"
                : $". m_SizeDelta.{part} is {N(r.sizeDelta[axis])}, which takes away all that its anchors give";
            cause.component = r;
            cause.fields = new[] { "m_AnchorMin", "m_AnchorMax", "m_SizeDelta" };
            return cause;
        }

        /// Why something that is drawn lands where nobody sees it.
        static Cause Outside(RectTransform r, Graphic graphic, Canvas canvas, out Rect seen)
        {
            seen = default;
            var root = canvas.rootCanvas;
            var world = root.renderMode == RenderMode.WorldSpace;
            var camera = CameraOf(canvas);
            // A second camera, or one that draws into a texture: nobody knows where on
            // the screen it ends up.
            var elsewhere = world && Array.FindAll(Camera.allCameras, c => Draws(c, canvas.gameObject.layer)).Length > 1 || camera != null && camera.targetTexture != null;
            // The layer of the nearest canvas decides, not that of the object in it.
            var layer = canvas.gameObject.layer;
            if (world && (camera == null || !camera.isActiveAndEnabled || !Draws(camera, layer)))
                return Is(canvas.transform, $"is on the layer {LayerMask.LayerToName(layer)}, which no camera that is on draws", null, "m_Layer");
            if (camera != null)
            {
                for (var t = camera.transform; t != null && !world; t = t.parent)
                    if (!t.gameObject.activeSelf)
                        return Is(t, $"is switched off, and with it the camera {camera.name}, which draws the canvas {root.name}", null, "m_IsActive");
                if (!camera.enabled && !world)
                    return Is(camera.transform, $"has its Camera switched off, which draws the canvas {root.name}", camera, "m_Enabled");
                if (!Draws(camera, layer))
                    return Is(canvas.transform, $"is on the layer {LayerMask.LayerToName(layer)}, which the camera {camera.name} does not draw", null, "m_Layer");
                float near = float.MaxValue, far = float.MinValue;
                r.GetWorldCorners(Corners);
                foreach (var corner in Corners)
                {
                    var away = camera.WorldToScreenPoint(corner).z;
                    near = Mathf.Min(near, away);
                    far = Mathf.Max(far, away);
                }
                if (!(world && elsewhere) && (far < camera.nearClipPlane || near > camera.farClipPlane))
                {
                    var cause = Is(world ? r : root.transform, far <= 0 ? $"is behind the camera {camera.name}"
                        : $"is {N(near)} away from the camera {camera.name}, which only draws from {N(camera.nearClipPlane)} to {N(camera.farClipPlane)}");
                    if (!world)
                        (cause.component, cause.fields) = (root, new[] { "m_PlaneDistance" });
                    return cause;
                }
                elsewhere |= near <= 0; // no place on the screen for what is partly behind the camera
            }
            var drawn = r.rect;
            if (graphic is TMPro.TMP_Text label)
            {
                var b = label.textBounds;
                drawn = new Rect(b.min, b.size);
            }
            else if (graphic is Text)
                drawn = new Rect(r.rect.center, Vector2.one); // its letters are not known one by one
            seen = InPixels(r, drawn, canvas);
            if ((seen.width <= Tiny || seen.height <= Tiny) && !elsewhere)
                return Is(r, "covers no pixels, because of the rotation or scale of it or of something it is in");
            for (Transform t = r; t != null; t = t.parent)
            {
                if (t != r && t is RectTransform m && Cuts(m, graphic, out var hole))
                {
                    var flat = m.rect.height <= Tiny ? 1 : m.rect.width <= Tiny ? 0 : -1;
                    if (flat >= 0)
                    {
                        var cause = Flat(m, flat);
                        cause.text += cause.at == m ? ", and it cuts off all that is in it" : $", and so has {m.name}, which cuts off all that is in it";
                        return cause;
                    }
                    // Its shape is made of what it draws, and that is nothing.
                    if (m.TryGetComponent(out Mask mask) && mask.isActiveAndEnabled && mask.graphic is Graphic shape && shape.isActiveAndEnabled)
                    {
                        if (shape.color.a < Faint)
                            return Is(m, $"has a Mask that hides all that is in it, because the colour of its {shape.GetType().Name} has alpha 0", shape, shape is TMPro.TMP_Text ? "m_fontColor" : "m_Color");
                        if (Fade(shape) <= 0)
                            return Is(m, $"has a Mask that hides all that is in it, because its {shape.GetType().Name} was faded out while running");
                    }
                    if (!Clip(ref seen, InPixels(m, hole, canvas)) && !elsewhere)
                        return Is(m, "cuts off what lies outside of it, and this does");
                }
                if (t.TryGetComponent(out Canvas c) && c.overrideSorting)
                    break;
            }
            if (elsewhere)
            {
                seen = default;
                return null;
            }
            var screen = Handles.GetMainGameViewSize();
            if (Clip(ref seen, new Rect(0, 0, screen.x, screen.y)))
                return null;
            // Moved out together with something it is in?
            var at = r;
            for (var p = r.parent as RectTransform; p != null && p != root.transform; p = p.parent as RectTransform)
            {
                var place = InPixels(p, p.rect, canvas);
                if (place.width > Tiny && place.height > Tiny && !Clip(ref place, new Rect(0, 0, screen.x, screen.y)))
                    at = p;
            }
            var off = Is(at, "lies outside the screen", at, "m_AnchoredPosition", "m_AnchorMin", "m_AnchorMax");
            off.more = $", at pixels {At(InPixels(at, at.rect, canvas))}";
            return off;
        }

        /// The part of an object that lets things in it be seen, if it cuts them off at all.
        static bool Cuts(RectTransform m, Graphic graphic, out Rect hole)
        {
            hole = m.rect;
            if (!(graphic is MaskableGraphic inside) || !inside.maskable)
                return false;
            if (m.TryGetComponent(out RectMask2D box) && box.isActiveAndEnabled)
            {
                var edge = box.padding; // left, bottom, right, top
                hole = Rect.MinMaxRect(hole.xMin + edge.x, hole.yMin + edge.y, hole.xMax - edge.z, hole.yMax - edge.w);
                return true;
            }
            return m.TryGetComponent(out Mask mask) && mask.isActiveAndEnabled && mask.graphic != null && mask.graphic.enabled;
        }

        /// What is drawn over all that would be seen of an object. What lies in the
        /// object itself does not count.
        static Cause Covered(Graphic low, Rect seen, ref KeyValuePair<Graphic, Rect> lid)
        {
            bool Over(Graphic g, Rect area) => Holds(area, seen) && !g.transform.IsChildOf(low.transform) && Later(g, low);
            if (lid.Key == null || !Over(lid.Key, lid.Value))
            {
                var found = false;
                foreach (var g in UnityEngine.Object.FindObjectsByType<Graphic>(FindObjectsSortMode.None))
                    // What is in the world can itself be behind something.
                    if ((g is Image || g is RawImage) && g.canvas != null && g.canvas.rootCanvas.renderMode != RenderMode.WorldSpace
                        && Over(g, InPixels(g.rectTransform, g.rectTransform.rect, g.canvas))
                        && Unseen(g.rectTransform, out var area) == null && Holds(area, seen) && Solid(g))
                    {
                        lid = new KeyValuePair<Graphic, Rect>(g, area);
                        found = true;
                        break;
                    }
                if (!found)
                    return null;
            }
            return Is(lid.Key.transform, "is drawn later and lies over all of it");
        }

        static bool Holds(Rect a, Rect b) =>
            a.xMin <= b.xMin + 0.5f && a.yMin <= b.yMin + 0.5f && a.xMax >= b.xMax - 0.5f && a.yMax >= b.yMax - 0.5f;

        /// Whether nothing can be seen through a picture.
        static bool Solid(Graphic g)
        {
            var skin = g.canvasRenderer;
            if (g.color.a * skin.GetAlpha() * skin.GetInheritedAlpha() < 0.99f || g.material != g.defaultMaterial
                || Quaternion.Angle(g.transform.rotation, g.canvas.rootCanvas.transform.rotation) > 0.1f)
                return false;
            for (var t = g.transform.parent; t != null; t = t.parent)
                if (t.TryGetComponent(out Mask mask) && mask.isActiveAndEnabled)
                    return false; // its shape can have any outline
            if (g is RawImage raw)
                return raw.texture == null || raw.texture is Texture2D t2
                    && !UnityEngine.Experimental.Rendering.GraphicsFormatUtility.HasAlphaChannel(t2.graphicsFormat);
            var image = (Image)g;
            var sprite = image.overrideSprite;
            return sprite == null || !image.preserveAspect && image.fillCenter && (image.type != Image.Type.Filled || image.fillAmount >= 1)
                && Bounds(sprite, out var paint) && paint.solid;
        }

        /// Whether one is certainly drawn after the other.
        static bool Later(Graphic a, Graphic b)
        {
            Canvas x = Sorted(a.canvas), y = Sorted(b.canvas);
            if (x == y)
            {
                // An object comes before what is in it, and otherwise the order of
                // the hierarchy counts, below the last object that both are in.
                Transform s = a.transform, t = b.transform;
                if (t.IsChildOf(s) || s.IsChildOf(t))
                    return s != t && s.IsChildOf(t);
                while (!t.IsChildOf(s.parent))
                    s = s.parent;
                while (t.parent != s.parent)
                    t = t.parent;
                return s.GetSiblingIndex() > t.GetSiblingIndex();
            }
            Camera m = CameraOf(x), n = CameraOf(y);
            if (m == null != (n == null))
                return m == null; // what lies over the screen comes after all cameras
            if (m != n)
                // A render pipeline can have an order of its own.
                return m.depth > n.depth && m.targetTexture == null && UnityEngine.Rendering.GraphicsSettings.currentRenderPipeline == null;
            float Away(Graphic g) => m.WorldToScreenPoint(g.transform.position).z;
            if (m != null && Away(a) > Away(b) * 1.001f)
                return false; // something in the world could stand between them
            if (x.sortingLayerID != y.sortingLayerID)
                return m != null && SortingLayer.GetLayerValueFromID(x.sortingLayerID) > SortingLayer.GetLayerValueFromID(y.sortingLayerID);
            return x.sortingOrder > y.sortingOrder;
        }

        /// The canvas that decides when something is drawn.
        static Canvas Sorted(Canvas c)
        {
            while (!c.isRootCanvas && !c.overrideSorting && c.transform.parent.GetComponentInParent<Canvas>() is Canvas above && above != null)
                c = above;
            return c;
        }

        /// Leaves only what both have in common. False: nothing.
        static bool Clip(ref Rect a, Rect b)
        {
            a = Rect.MinMaxRect(Mathf.Max(a.xMin, b.xMin), Mathf.Max(a.yMin, b.yMin), Mathf.Min(a.xMax, b.xMax), Mathf.Min(a.yMax, b.yMax));
            return a.width > Tiny && a.height > Tiny;
        }

        // ----

        static Rect Around(RectTransform r, Rect local, Func<Vector3, Vector2> to)
        {
            Vector2 min = Vector2.positiveInfinity, max = Vector2.negativeInfinity;
            foreach (var corner in new[] { new Vector2(local.xMin, local.yMin), new Vector2(local.xMax, local.yMin), new Vector2(local.xMin, local.yMax), new Vector2(local.xMax, local.yMax) })
            {
                var p = to(r.TransformPoint(corner));
                min = Vector2.Min(min, p);
                max = Vector2.Max(max, p);
            }
            return Rect.MinMaxRect(min.x, min.y, max.x, max.y);
        }

        static Rect InCanvas(RectTransform r, Rect local, Canvas root)
        {
            var whole = ((RectTransform)root.transform).rect;
            var a = Around(r, local, p => root.transform.InverseTransformPoint(p));
            return new Rect(a.x - whole.xMin, whole.yMax - a.yMax, a.width, a.height);
        }

        static readonly Vector3[] Corners = new Vector3[4];

        static bool Draws(Camera camera, int layer) => (camera.cullingMask & 1 << layer) != 0;

        /// The camera that draws a canvas; null for one that lies over the screen.
        static Camera CameraOf(Canvas canvas)
        {
            var root = canvas.rootCanvas;
            // Without its camera, a canvas for a camera is drawn as an overlay.
            if (root.renderMode != RenderMode.WorldSpace)
                return root.renderMode == RenderMode.ScreenSpaceOverlay ? null : root.worldCamera;
            // In the world, every camera draws what is on its layers. The one that the
            // canvas names is only for clicks.
            var named = root.worldCamera != null ? root.worldCamera : Camera.main;
            if (named != null && named.isActiveAndEnabled && Draws(named, canvas.gameObject.layer))
                return named;
            return Array.Find(Camera.allCameras, c => Draws(c, canvas.gameObject.layer)) ?? named;
        }

        static Rect InPixels(RectTransform r, Rect local, Canvas canvas)
        {
            var camera = CameraOf(canvas);
            var a = Around(r, local, p => RectTransformUtility.WorldToScreenPoint(camera, p));
            return new Rect(a.x, Handles.GetMainGameViewSize().y - a.yMax, a.width, a.height);
        }

        static bool Bounds(Sprite sprite, out Paint paint)
        {
            if (Visible.TryGetValue(sprite, out paint))
                return true;
            Rect inside;
            Vector2 offset;
            var source = sprite.texture;
            var own = sprite.packed ? AssetDatabase.LoadAssetAtPath<Texture2D>(AssetDatabase.GetAssetPath(sprite)) : null;
            if (own != null)
            {
                // Its own picture is easier to read than its place in the atlas.
                source = own;
                inside = sprite.rect;
                offset = Vector2.zero;
            }
            else try
            {
                inside = sprite.textureRect;
                offset = sprite.textureRectOffset;
                // Whole pixels, so that none is mixed with the one beside it.
                var whole = Rect.MinMaxRect(Mathf.Floor(inside.xMin), Mathf.Floor(inside.yMin), Mathf.Ceil(inside.xMax), Mathf.Ceil(inside.yMax));
                offset -= inside.position - whole.position;
                inside = whole;
            }
            catch (UnityException)
            {
                return false; // tightly packed into an atlas
            }
            if (own == null && sprite.packed && sprite.packingRotation != SpritePackingRotation.None)
                return false;
            var target = RenderTexture.GetTemporary(Mathf.Max(1, Mathf.RoundToInt(inside.width)), Mathf.Max(1, Mathf.RoundToInt(inside.height)), 0, RenderTextureFormat.ARGB32);
            Graphics.Blit(source, target, new Vector2(inside.width / source.width, inside.height / source.height), new Vector2(inside.x / source.width, inside.y / source.height));
            var picture = Read(target);
            RenderTexture.ReleaseTemporary(target);
            var pixels = picture.GetPixels32();
            int w = picture.width, h = picture.height, left = w, right = -1, bottom = h, top = -1;
            var solid = true;
            for (var i = 0; i < pixels.Length; i++)
            {
                solid &= pixels[i].a >= 250;
                if (pixels[i].a > 12)
                {
                    left = Mathf.Min(left, i % w);
                    right = Mathf.Max(right, i % w);
                    bottom = Mathf.Min(bottom, i / w);
                    top = Mathf.Max(top, i / w);
                }
            }
            UnityEngine.Object.DestroyImmediate(picture);
            var size = sprite.rect.size;
            var part = right < 0 ? default : new Rect((offset.x + left) / size.x, (offset.y + bottom) / size.y, (right - left + 1) / size.x, (top - bottom + 1) / size.y);
            // A border that was cut away when it was packed is transparent too.
            Visible[sprite] = paint = new Paint { part = part, solid = solid && part.width > 0.999f && part.height > 0.999f };
            return true;
        }
    }
}
