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
            if (!Application.isBatchMode)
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
                if ((string)size.GetType().GetProperty("baseText").GetValue(size) != OurSize)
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
        internal static string StartFilm(int count, float seconds, Func<string> act)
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
            host.StartCoroutine(Film(film, count, seconds, act));
            return null;
        }

        static void DropShots()
        {
            foreach (var shot in Shots)
                RenderTexture.ReleaseTemporary(shot.Value);
            Shots.Clear();
        }

        static IEnumerator Film(int mine, int count, float seconds, Func<string> act)
        {
            var end = new WaitForEndOfFrame();
            int width = Screen.width, height = Screen.height;
            var scale = CellScale(count, width, height);
            int w = Mathf.Max(1, Mathf.RoundToInt(width * scale)), h = Mathf.Max(1, Mathf.RoundToInt(height * scale));
            yield return end;
            if (!filming || mine != film)
                yield break;
            filmProblem = act?.Invoke();
            var start = Time.realtimeSinceStartup;
            var step = count > 1 ? seconds / (count - 1) : 0;
            for (var due = 0f; filmProblem == null && Shots.Count < count;)
            {
                yield return end;
                if (!filming || mine != film)
                    yield break;
                var now = Time.realtimeSinceStartup - start;
                if (now < due)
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
                due = Mathf.Max(due + step, now + step / 2);
                if (now >= seconds && Shots.Count > 1)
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
                if (problem == null && Cells.Count == 0)
                    problem = "Unity reloaded its scripts before the pictures were finished.";
                return true;
            }
            // Unity leaves out frames of a window that nobody looks at.
            var view = PlayModeWindow.GetViewType() == PlayModeWindow.PlayModeViewTypes.SimulatorView ? Simulator() : View();
            if (view != null)
                view.Repaint();
            if (Shots.Count == 0 && !brought && EditorApplication.timeSinceStartup - since > 3)
            {
                // The Game view is probably closed or behind another tab.
                brought = true;
                ShowGame();
            }
            if (EditorApplication.isPlaying && EditorApplication.timeSinceStartup - since < seconds + 10)
                return false;
            filming = false;
            DropShots();
            problem = "The pictures were not finished. The scene may have changed meanwhile, or the game was stopped or paused.";
            return true;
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

        static readonly Dictionary<Sprite, Rect> Visible = new Dictionary<Sprite, Rect>();

        /// Sizes of an object and what is in it, or why not in `problem`.
        internal static string Measure(string target, Func<Transform, string> pathOf, out string problem)
        {
            problem = null;
            Visible.Clear();
            var all = new List<KeyValuePair<string, RectTransform>>();
            foreach (var r in UnityEngine.Object.FindObjectsByType<RectTransform>(FindObjectsInactive.Include, FindObjectsSortMode.None))
                all.Add(new KeyValuePair<string, RectTransform>(pathOf(r), r));
            var hits = all.FindAll(a => a.Key == target);
            if (hits.Count == 0)
                hits = all.FindAll(a => ("/" + a.Key).EndsWith("/" + target));
            var on = hits.FindAll(a => a.Value.gameObject.activeInHierarchy);
            if (on.Count > 0)
                hits = on;
            if (hits.Count == 0)
            {
                problem = $"No UI object is called \"{target}\" in the open scenes.";
                return null;
            }
            // Several of one name, such as the rows of a list, are all of interest.
            hits.Sort((a, b) => string.CompareOrdinal(a.Key, b.Key));
            Canvas.ForceUpdateCanvases();
            var text = new StringBuilder("Units: left, top, width x height in the root canvas, from its top left. Pixels: the same in the Game view, "
                + N(Handles.GetMainGameViewSize().x) + "x" + N(Handles.GetMainGameViewSize().y) + ".\n");
            var lines = 0;
            foreach (var hit in hits)
                foreach (var r in hit.Value.GetComponentsInChildren<RectTransform>(true))
                    if (++lines <= 80)
                        Line(r, pathOf(r), text);
            if (lines > 80)
                text.Append($"... {lines - 80} more; name an object further down\n");
            return text.ToString();
        }

        static string N(float f) => (Mathf.Abs(f) < 0.05f ? 0 : f).ToString("0.#", System.Globalization.CultureInfo.InvariantCulture);
        static string At(Rect r) => $"{N(r.x)}, {N(r.y)}, {N(r.width)} x {N(r.height)}";
        static string Pair(Vector2 v) => "(" + v.x.ToString("0.###", System.Globalization.CultureInfo.InvariantCulture) + ", " + v.y.ToString("0.###", System.Globalization.CultureInfo.InvariantCulture) + ")";

        static void Line(RectTransform r, string path, StringBuilder text)
        {
            var canvas = r.GetComponentInParent<Canvas>(true);
            text.Append(path).Append(r.gameObject.activeInHierarchy ? "" : "  [off]").Append('\n');
            if (canvas == null)
            {
                text.Append("  not in a canvas\n");
                return;
            }
            var root = canvas.rootCanvas;
            text.Append($"  units {At(InCanvas(r, r.rect, root))}  pixels {At(InPixels(r, r.rect, root))}  anchors {Pair(r.anchorMin)}-{Pair(r.anchorMax)} pivot {Pair(r.pivot)}\n");
            var image = r.GetComponent<Image>();
            if (image != null && image.sprite != null)
            {
                var sprite = image.overrideSprite;
                text.Append($"  image {sprite.name}, {N(sprite.rect.width)} x {N(sprite.rect.height)}");
                if (image.type != Image.Type.Simple)
                    text.Append($", {image.type}; its visible part is not worked out\n");
                else if (!Bounds(sprite, out var part))
                    text.Append("; its visible part cannot be read\n");
                else if (part.width <= 0)
                    text.Append("; completely transparent\n");
                else
                {
                    var drawn = r.rect;
                    if (image.preserveAspect)
                    {
                        var scale = Mathf.Min(drawn.width / sprite.rect.width, drawn.height / sprite.rect.height);
                        var size = sprite.rect.size * scale;
                        drawn = new Rect(drawn.position + Vector2.Scale(drawn.size - size, r.pivot), size);
                    }
                    var seen = new Rect(drawn.x + part.x * drawn.width, drawn.y + part.y * drawn.height, part.width * drawn.width, part.height * drawn.height);
                    text.Append($"; visible without its transparent border: units {At(InCanvas(r, seen, root))}  pixels {At(InPixels(r, seen, root))}  ({Mathf.RoundToInt(100 * seen.width / r.rect.width)}% x {Mathf.RoundToInt(100 * seen.height / r.rect.height)}% of the object)\n");
                }
            }
            var label = r.GetComponent<TMPro.TMP_Text>();
            if (label != null && r.gameObject.activeInHierarchy && label.text != "")
            {
                var b = label.textBounds;
                text.Append($"  text size {N(label.fontSize)}, drawn {N(b.size.x)} x {N(b.size.y)} in its own units{(label.isTextOverflowing ? ", DOES NOT FIT" : "")}\n");
            }
        }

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

        static Rect InPixels(RectTransform r, Rect local, Canvas root)
        {
            // Without its camera, a canvas for a camera is drawn as an overlay.
            var camera = root.renderMode == RenderMode.ScreenSpaceOverlay ? null
                : root.worldCamera != null || root.renderMode != RenderMode.WorldSpace ? root.worldCamera : Camera.main;
            var a = Around(r, local, p => RectTransformUtility.WorldToScreenPoint(camera, p));
            return new Rect(a.x, Handles.GetMainGameViewSize().y - a.yMax, a.width, a.height);
        }

        /// The part of the sprite that is not transparent, from 0 to 1.
        static bool Bounds(Sprite sprite, out Rect part)
        {
            if (Visible.TryGetValue(sprite, out part))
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
            for (var i = 0; i < pixels.Length; i++)
                if (pixels[i].a > 12)
                {
                    left = Mathf.Min(left, i % w);
                    right = Mathf.Max(right, i % w);
                    bottom = Mathf.Min(bottom, i / w);
                    top = Mathf.Max(top, i / w);
                }
            UnityEngine.Object.DestroyImmediate(picture);
            var size = sprite.rect.size;
            part = right < 0 ? default : new Rect((offset.x + left) / size.x, (offset.y + bottom) / size.y, (right - left + 1) / size.x, (top - bottom + 1) / size.y);
            Visible[sprite] = part;
            return true;
        }
    }
}
