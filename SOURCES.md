# แหล่งอ้างอิง

งานนี้ไม่ได้เปิด ค้น หรืออ้างอิง Unity MCP ตัวอื่น ชื่อ tool และข้อความทั้งหมดคิดใหม่จากงานที่ผู้ใช้ต้องทำ
เคยรัน MCP ตัวอื่นเพื่อเทียบความเร็วเท่านั้น โดยดูแค่ผลถูกผิด เวลา token และค่าใช้จ่าย ไม่ได้ดูโค้ดหรือรายชื่อ tool

โจทย์ของ 0.6.0 (ค่าต้นทางของ override, การรอในเกม และเหตุที่มองไม่เห็น UI) มาจากรายการสิ่งที่ยังขาด ซึ่งผู้ใช้คนหนึ่งเขียนให้
ใช้เฉพาะโจทย์ ชื่อ tool, parameter, ข้อความ และวิธีทำคิดเอง
โจทย์ของ 0.7.0 (รอโค้ด async, scene ที่ติดธงหลัง compile, ไฟล์ที่เทสลบ, โค้ดจากไฟล์ และการเทียบทีละเฟรม) มาจากผู้ใช้คนเดิม วิธีทำคิดเอง

## เอกสารทางการ
| เรื่อง | แหล่ง |
|---|---|
| Unity: argument ของ Editor | https://docs.unity.com/en-us/engine/6000.5/manual/unity-editor/command-line-arguments/editor |
| Unity: รูปแบบ scene แบบ text | https://docs.unity.com/en-us/engine/6000.5/manual/working-with-scenes/text-scene-format/yamlscene-example |
| Unity Test Framework 1.7: `TestRunnerApi`, `ICallbacks`, `ITestResultAdaptor`, `Filter`, `ExecutionSettings` | https://docs.unity3d.com/Packages/com.unity.test-framework@1.7/api/ |
| Unity Test Framework 1.5: argument รันเทส (หน้าของ 1.7 เปิดไม่ได้) | https://docs.unity3d.com/Packages/com.unity.test-framework@1.5/manual/reference-command-line.html |
| MCP | https://modelcontextprotocol.io/specification/2026-07-28 |
| MCP Rust SDK (`rmcp` 3.17): README, โค้ดและเทสของ SDK | https://github.com/modelcontextprotocol/rust-sdk |
| การถามผู้ใช้ก่อนเขียน (MCP elicitation) | สเปก MCP ข้างบน และโค้ดของ `rmcp` 3.17 |
| Unity API ที่ใช้เขียนไฟล์ขณะเปิดอยู่: `AssetDatabase.ImportAsset`, `EditorSceneManager.OpenScene`, `PrefabStageUtility`, `EditorUtility.IsDirty` | ทดลองจริงกับ Unity 6000.5.6f1 |
| Unity API ของการเล่นเกม: `EditorApplication.EnterPlaymode`, `EditorSceneManager.playModeStartScene`, `ScreenCapture.CaptureScreenshot`, `Application.logMessageReceivedThreaded`, `CompilationPipeline.assemblyCompilationFinished`, `EventSystem.RaycastAll`, `ExecuteEvents` | ทดลองจริงกับ Unity 6000.5.6f1 |
| Unity: override ที่ Unity ใส่ให้เองบน root ของ prefab ที่วาง (`PrefabUtility.IsDefaultOverride`) | https://docs.unity.com/en-us/engine/6000.5/script-reference/unityeditor/prefabutility/isdefaultoverride |
| Unity: เหตุที่ UI ไม่ถูกวาด (`CanvasGroup`, `CanvasRenderer`, `RectTransform.drivenByObject`) | https://docs.unity.com/en-us/engine/6000.5/script-reference/unityengine/canvasgroup และหน้า `canvasrenderer`, `recttransform` ที่เดียวกัน แล้วทดลองจริง |
| หน้าต่างของ Unity ที่ MCP เปิดเอง: `EnumWindows`, `GetWindowThreadProcessId`, `IsWindowVisible`, `IsIconic`, `GetWindowLongW`, `ShowWindowAsync` | เอกสาร Win32 ของ Microsoft และทดลองจริง |
| รันโค้ด C#: ตัวเลือกของ `csc` (Roslyn ที่มากับ Unity), `Assembly.Load`, `Thread.Abort`, `EditorSceneManager.RestoreSceneManagerSetup` | เอกสาร Microsoft และ Unity และทดลองจริงกับ Unity 6000.5.6f1 |
| คืนไฟล์ที่โค้ดแก้: `git status --porcelain -z`, `git cat-file --filters`, `--no-optional-locks` | เอกสาร git และทดลองจริง |
| ส่งภาพใน MCP เป็น base64 | crate `base64` |
| เทียบบรรทัดที่เปลี่ยน | crate `similar` 3.3 |
| MSBuild: ย้าย output ด้วย `DirectoryBuildPropsPath` | ข้อความ error MSB3540 ของ .NET SDK 10 แล้วทดลองจริง |

## สิ่งที่พิสูจน์จากไฟล์ของเกมจริง (อ่านอย่างเดียว)
- เลข object ของ prefab ซ้อนคือ `(เลขใน source XOR เลขของ PrefabInstance) & 0x7FFFFFFFFFFFFFFF`
  ตรงทุกจุด 428 จาก 428 ใน prefab ส่วน scene ใช้เลขอื่น จึงอ่านคู่จากส่วน `stripped`
- ตัวอ่าน YAML อ่านได้ครบ 84,144 ส่วน และเทียบกับ PyYAML 600 ไฟล์
  ต่างกัน 2 ไฟล์ เพราะ PyYAML ตัดข้อความหลัง ` #` ที่ Unity เขียนเป็นข้อความจริง

## สิ่งที่พิสูจน์กับ Unity 6000.5.6f1
เทียบสำเนา prefab 309 ไฟล์ (prefab ซ้อนทั้งหมดของเกมจริงและต้นทาง) กับที่ Unity โหลดได้จริง ตรงกันทั้ง 6,273 object และ 40,191 ค่า
ครอบคลุมโครงสร้าง ลำดับ การเปิดปิด ชนิด component และค่าใน Transform

เทียบค่าทุกช่องอีกรอบกับ prefab 483 ไฟล์และ scene 55 ไฟล์ (14,476 object) ตรงกัน 1,168,033 ค่า รวมค่าใน script 658,677 ค่า
ที่ต่าง 15,351 จุดไล่ดูแยกตามช่องแล้ว ไม่พบว่าอ่านผิด:
- Unity คำนวณหรืออัปเกรดเองตอนโหลด: `m_LocalPosition` ของ RectTransform, ขนาดของ Canvas หลัก, แถบ Slider, script ที่ปรับ layout เอง, `m_SortingLayer`, `m_Script` ของ UI รุ่นเก่า
- ไฟล์ต้นทาง (รูป, model, effect) ไม่ได้คัดลอกไปโปรเจกต์ทดลอง
- `m_Children` ดิบยังมีลูกที่ถูกลบด้วย override แต่โครงสร้างที่แสดงถูกต้อง

การแก้ค่า ทดสอบกับโปรเจกต์ทดลองเท่านั้น:
- ให้ Unity เขียนไฟล์ที่ MCP แก้แล้วซ้ำ (prefab, prefab ซ้อน, variant, scene, material, `.asset` และข้อความ 250 แบบ) ได้ byte ตรงกัน
- ให้ Unity อ่านค่าที่แก้กลับมา: ตัวเลข, enum, reference, override, list ของเลข 11 ชนิด และข้อความทุกแบบ ตรงกับที่ขอ
- งานที่ยังไม่ save ใน scene และ Prefab Mode ยังอยู่ครบ เมื่อเขียน prefab ต้นทางที่มันใช้
- ข้อความที่มีช่องว่างติดกันหลายตัวอาจตัดบรรทัดต่างจาก Unity เพราะแบบของ Unity อ่านกลับแล้วช่องว่างหาย
- ลองเตรียมแก้ในหน่วยความจำกับไฟล์ของเกมจริง 26,673 จุด (ไม่เขียนไฟล์) จุดที่เตรียมได้ 16,158 จุดเปลี่ยนเฉพาะค่าที่ขอ ที่เหลือปฏิเสธพร้อมเหตุผล
- Unity ที่เปิดอยู่: เขียนไฟล์, import และเปิด scene ใหม่ต้องอยู่ในจังหวะเดียวกัน มิฉะนั้น Unity หยุดตอบ
- Unity 6000.5.6f1 ติดธง dirty ให้ตัว `Shader` เองโดยไม่มีใครแก้ (ไม่ใช่ `ShaderImporter`) และติดใหม่เมื่อเปิดโปรเจกต์อีกครั้ง ทดลองกับสำเนา shader ของเกมจริง ยังไม่ได้แยกว่าขั้นไหนทำให้ติด
- `AssetDatabase.SaveAssets` เขียนเฉพาะ asset ที่ `IsNativeAsset` เป็นจริง กับ prefab ส่วน shader, compute shader, texture, model, script, UXML และ USS
  ไม่ถูกเขียนและธงไม่หาย และ `IsNativeAsset` ของ prefab เป็นเท็จ ทั้งที่ Unity save ได้
- import settings ที่ `SetDirty` ค้างไว้ `SaveAssets` ไม่เขียนลง `.meta` และธงไม่หาย
- ฟอนต์ TextMeshPro แบบ dynamic: แค่มีข้อความที่มีตัวอักษรใหม่แสดง ทั้งตอนเล่นและในฉากที่เปิด Unity ก็ติดธง dirty ให้รูปตัวอักษร (`Texture2D` ในไฟล์ฟอนต์) โดยไม่ติดที่ตัวฟอนต์
- `EditorSceneManager.SaveScene` แม้สั่งแค่เก็บสำเนา ก็ save asset ที่ค้างอยู่ทั้งหมดด้วย จึงไม่ใช้ทำสำเนา
- `PlayModeWindow.SetCustomRenderingResolution` เพิ่มขนาดลงเมนูของ Game view และเขียนลงดิสก์ทันที ซึ่งทุกโปรเจกต์ใช้ร่วมกัน ถ้าชื่อซ้ำจะแก้รายการเดิม
  การลบแค่ในหน่วยความจำจึงไม่พอ ต้องสั่ง `SaveToHDD` ด้วย (ทดลองแล้วรายการค้างจริง)
- นอก Play Mode `Screen.width/height` ไม่ใช่ขนาดของ Game view จึงใช้ `Handles.GetMainGameViewSize`
- `Sprite.textureRect` เป็นเศษพิกเซลได้
- ถ้าเปิดแต่มุมมอง Simulator จะไม่มีหน้าต่าง Game view ให้เปลี่ยนขนาด จึงเปิดชั่วคราวแล้วปิด และคืนมุมมองเดิม
- ระหว่าง Play เขียนและ import prefab, material และ `.asset` ใหม่ได้ ค่าใหม่ใช้ได้ทันทีและยังอยู่หลังหยุดเกม
- `Undo.RecordObject` แล้ว save ไม่ทำให้ asset ติดธง dirty อีก แม้หลัง `FlushUndoRecordObjects` แต่ Inspector ที่เรียก `SetDirty` ตอนวาดทำให้ติดธงโดยเนื้อหาไม่เปลี่ยน
- `InternalEditorUtility.LoadSerializedFileAndForget` เรียก `OnEnable` และ `OnValidate` ของคลาสในสำเนา คลาสที่เก็บตัวเองใน static จะเสีย จึงใช้เฉพาะคลาสที่ไม่มีโค้ดแบบนี้
  ส่วน `SaveToSerializedFileAndForget` ไม่รับ object ที่อยู่ในไฟล์ของโปรเจกต์แล้ว
- `EditorJsonUtility.ToJson` ยังแสดง GUID ของ asset ที่หายไปแล้ว จึงแยกจากช่องที่ถูกล้างได้
- สคริปต์ที่เขียนค่าใน `OnValidate` เปลี่ยน prefab ในหน่วยความจำตอนโหลดโดยไม่ติดธง แต่ติดธงหลังโหลดสคริปต์ใหม่ ถ้าเป็น prefab ซ้อน ธงติดที่ object ชนิด `UnityEngine.Object` ซึ่งเก็บ override (`PrefabInstance`)
- `AssetDatabase.SaveAssetIfDirty` เรียก `AssetModificationProcessor.OnWillSaveAssets` ก่อนเขียนไฟล์

การถอด override (0.6.0) เทียบกับ `PrefabUtility.RevertPropertyOverride` แล้ว save ในโปรเจกต์ทดลอง:
- ไฟล์ตรงกันทุก byte 140 จาก 142 กรณี อีก 2 กรณีเป็นการถอดเลขตัวเดียวของ `m_LocalRotation` ซึ่ง Unity ปรับเลขทั้งสี่ใหม่ จึงให้ถอดทั้งก้อนเท่านั้น
- Unity ลบเฉพาะบรรทัดของ override นั้น ถอดได้แม้เป็นตัวที่ Unity ใส่ให้เอง และไม่เขียนกลับเมื่อ save ครั้งต่อไป เมื่อไม่เหลือสักตัวจะเขียน `m_Modifications: []`
- Revert ทั้ง list คือถอดทั้งจำนวนช่องและ override ของทุกช่อง
- ลองเตรียมถอดในหน่วยความจำกับไฟล์ของเกมจริง 5,368 จุด (ไม่เขียนไฟล์) เตรียมได้ 4,019 จุด ที่เหลือปฏิเสธพร้อมเหตุผล

สอง session ถาม Unity ตัวเดียวกันพร้อมกัน (0.6.0): วางไฟล์คำขอด้วย hard link ซึ่งไม่ทับไฟล์ที่มีอยู่ และรอคิวได้ 3 วินาที ลองสลับกัน 40 ครั้ง ได้คำตอบครบ

เหตุที่มองไม่เห็น UI (0.6.0) ดูจากภาพที่ Unity วาดจริง:
- Canvas ที่อยู่ใต้ Canvas ที่ปิดอยู่ ไม่ถูกวาด
- ของใต้ `CanvasGroup` ที่ alpha 0 ไม่ถูกวาด แม้มี Canvas ของตัวเอง ยกเว้นมี `CanvasGroup` ที่เปิด `ignoreParentGroups` ซึ่งยังถูกวาด ต่างจากที่เอกสารเขียน
- `CanvasGroup` ที่ปิดอยู่ไม่มีผล
- กล้องดู layer ของ Canvas ที่ใกล้ที่สุด ไม่ใช่ของแต่ละชิ้นใน Canvas และไม่ใช่ของ Canvas ตัวนอก
- Canvas ของกล้องไม่ถูกวาดเมื่อกล้องนั้นปิดอยู่ หรือเมื่อ plane distance อยู่นอกช่วง near ถึง far ของกล้อง
- Canvas แบบ World Space ถูกวาดโดยทุกกล้องที่เปิดอยู่และเห็น layer ของมัน ไม่ใช่เฉพาะกล้องที่ตั้งไว้ใน Canvas
- `Mask` ที่ภาพของมันมี alpha 0 ซ่อนทุกอย่างข้างใน แต่ alpha 1/255 ไม่ซ่อน
- `Renderer.isVisible` เป็น true ใน editor ได้ แม้ไม่มีกล้องของเกมเห็น จึงเทียบกับมุมมองของกล้องเอง
- ข้อความที่กรอบสูง 0 ไม่ถูกวาดเมื่อตั้งให้ตัดส่วนเกิน แต่ยังถูกวาดเมื่อตั้งให้ล้นได้
- raycast ของ uGUI ยังโดนจุดกึ่งกลางของชิ้นที่กว้างหรือสูง 0 หรือ scale 0 และโดนของที่ `CanvasGroup` จางจนมองไม่เห็น

การรันเทสและโหลดสคริปต์ใหม่ (0.7.0) อ่านโค้ดของ Unity ใน `Library/PackageCache` และทดลองจริง:
- `com.unity.test-framework` 1.7.0 (`Filter.cs`, `RuntimeTestRunnerFilter.cs`, `CommandLineOption.cs`, `SettingsBuilder.cs`): `testNames` เทียบชื่อเต็ม `groupNames` เทียบด้วย regex และต้องผ่านทั้งสองอย่าง
  ใน batch mode `-testFilter` ถูกตัดด้วย `;` แล้วใช้เป็น regex ชื่อที่มีวงเล็บจึงต้อง escape
- `com.unity.test-framework.performance` 3.5.0 (`TestRunBuilder.cs`): ลบ `PerformanceTestRunInfo.json` กับ `PerformanceTestRunSettings.json` และ `.meta` หลังรันทุกครั้ง แม้โปรเจกต์มีไฟล์นี้อยู่ก่อน
- `OnValidate` ที่เรียก `EditorUtility.SetDirty` ทำให้ scene ติดธงหลังโหลดสคริปต์ใหม่ ถ้าแค่เปลี่ยนค่าของ transform จะไม่ติดธง

Unity ที่อยู่ข้างหลัง (0.7.0) ทดลองจริงนอก Play Mode: `Awaitable.NextFrameAsync` และ `EditorApplication.delayCall` ไม่ทำงาน แม้ของ toolbar ของ Unity เอง แต่ `EditorApplication.update` ยังทำงาน
หลังเกมหยุด Unity เลิกเรียก `Application.logMessageReceivedThreaded` ทั้งที่ handler ยังอยู่ จนกว่าจะมีการเพิ่ม handler อีกครั้ง

การรันทีละเฟรม (0.7.0) ทดลองจริง:
- `Time.captureFramerate` มีผลตั้งแต่เฟรมถัดไป จึงข้ามเฟรมแรก ๆ และต้องคืนค่าเดิมหลังโหลดสคริปต์ใหม่ด้วย
- เล่นฉากเดียวกันสองรอบ (animation, `UniTask.Delay`, ของที่สร้างใหม่ และ `UnityEngine.Random` ที่ตั้ง seed) ได้ค่าเท่ากันทุกเฟรมหลังเริ่ม แต่ตัวที่เดินอยู่ก่อนเริ่มบันทึกต่างกันทุกรอบ เว้นแต่โหลด scene ใหม่ระหว่างที่เวลาเดินคงที่แล้ว

การอัดวิดีโอ (0.8.0) ทดลองจริงกับการ์ดจอ NVIDIA, ffmpeg 8.1.1, Unity 6000.5.6f1:
- `ffmpeg -encoders` แสดงตัวอัดของการ์ดจอที่ไม่มีในเครื่องด้วย จึงต้องลองอัดจริงก่อน
- `AsyncGPUReadbackRequest` ใช้ได้แค่เฟรมที่ภาพมาถึง หลังจากนั้น `hasError` เป็น true ทั้งที่ไม่ผิดพลาด จึงรับผลผ่าน callback
- ใส่ `-colorspace`, `-color_primaries` หรือ `-color_range` เป็นตัวเลือกขาออก ทำให้ ffmpeg แปลงสีทุกภาพด้วย CPU (600 เฟรม 1440x1920: 10.9 วินาที) ถ้าใช้ `-vf setparams=...` จะติดแค่ป้าย (1.5 วินาที)
- ให้การ์ดจอแปลง RGB เป็น NV12 เองจะใช้สูตรของ BT.601 สีจึงเพี้ยนเมื่อโปรแกรมเล่นคิดว่าเป็น BT.709 ตอนนี้แปลงด้วย shader แทน และเทียบสีกับ `game_screenshot` แล้วต่างไม่เกิน 3 จาก 255 ทั้งโปรเจกต์แบบ Gamma และ Linear
- 600 เฟรม 1440x1920 ถ่วงเกมราว 0.7 ms ต่อเฟรม และทั้งงานใช้เวลาพอๆ กับ `game_record` ที่ไม่อัดวิดีโอ

ไม่ได้เทียบ: ParticleSystem, ไฟล์ `.asset`, prefab ของ asset สำเร็จรูป, และช่องที่มีเพียงฝั่งเดียว
เช่นช่องที่เพิ่มใน script แล้วแต่ยังไม่เคย save ลงไฟล์ ซึ่ง MCP ไม่แสดง
- root ของ Canvas และช่องที่ถูกคุมด้วย script อาจมีค่าใน Unity ไม่ตรงกับในไฟล์ แม้ไม่มีใครแก้
- root ของ prefab ใช้ชื่อไฟล์ ไม่ใช่ชื่อที่เก็บในไฟล์
- เลข object ที่คำนวณได้อาจชนกับ object อื่นในไฟล์เดียวกัน และ Unity เก็บไว้ทั้งคู่

## ชื่อ script จาก package
มาจาก package ที่มากับ Unity Editor และจาก `m_EditorClassIdentifier` ในไฟล์ asset ไม่ได้อ่าน `Library/PackageCache` เพื่อการนี้
