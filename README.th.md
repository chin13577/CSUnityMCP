# CSUnityMCP

*[Read in English](README.md)*

MCP server ที่ให้ AI (เช่น Claude Code) ทำงานกับโปรเจกต์ Unity ได้: อ่านและแก้ prefab กับ scene, เล่นเกมและกดปุ่ม, อ่าน Console, รันเทส และรันโค้ด C#
งานอ่านและแก้ค่าไม่ต้องเปิด Unity ตัว server เป็น `.exe` ไฟล์เดียวบน Windows

## ติดตั้ง
ต้องมี Windows, Unity 6 (ทดสอบกับ 6000.5), [git](https://git-scm.com/download/win) และ Claude Code หรือโปรแกรมอื่นที่ใช้ MCP ได้

1. เพิ่มบรรทัดนี้ใน `dependencies` ของ `Packages/manifest.json` แล้วกลับไปที่ Unity ให้โหลด package
   ```json
   "com.csunitymcp.testbridge": "https://github.com/chin13577/CSUnityMCP.git?path=/unity/com.csunitymcp.testbridge#v0.5.0",
   ```
2. ใน Unity เปิด `Window > CSUnityMCP` แล้วกด **Install server**
3. กด **Copy MCP settings for this project** แล้ววางลงในไฟล์ `.mcp.json` ที่โฟลเดอร์ของโปรเจกต์
   ถ้ามีไฟล์นี้อยู่แล้ว ให้เพิ่มเฉพาะส่วน `csunitymcp` เข้าไปใน `mcpServers` อย่าวางทับทั้งไฟล์
4. เปิด session ใหม่ของ Claude Code ในโฟลเดอร์ของโปรเจกต์ แล้วอนุญาต `csunitymcp`
5. พิมพ์ `/mcp` ต้องเห็น `csunitymcp` เป็น connected แล้วลองถาม "scene ที่เปิดอยู่มี object อะไรบ้าง"

ถ้ามี Unity MCP ตัวอื่นอยู่ ให้ปิดใน `/mcp` เพื่อไม่ให้ AI สลับไปใช้ตัวนั้น

### ใช้คนเดียวโดยไม่กระทบทีม
อย่า commit `Packages/manifest.json`, `Packages/packages-lock.json` และ `.mcp.json` ที่เปลี่ยนไป
`.mcp.json` มี path ในเครื่องของแต่ละคน ควรใส่ไว้ใน `.gitignore`

### อัปเดต
กด **Check for updates** แล้ว **Update to ...** ใน `Window > CSUnityMCP` จากนั้นเปิด session ใหม่

### ถอนออก
ลบ `csunitymcp` ออกจาก `.mcp.json`, ลบบรรทัด `com.csunitymcp.testbridge` ออกจาก `Packages/manifest.json` และลบโฟลเดอร์ `%LOCALAPPDATA%\csunitymcp`
(โฟลเดอร์นี้เก็บประวัติสำหรับ `change_undo` ของทุกโปรเจกต์ด้วย)

### ถ้าติดตั้งไม่ผ่าน
- Unity โหลด package ไม่ได้: พิมพ์ `git --version` ใน terminal ถ้าไม่เจอ ให้ลง git แล้วปิดเปิด Unity Hub กับ Unity
- หา Unity ไม่เจอ: ตั้ง environment variable `CSUNITYMCP_EDITOR` เป็น path ของ `Unity.exe`

## Tool
| ชื่อ | ใช้ทำอะไร |
|---|---|
| `asset_outline` | โครงสร้างของ prefab หรือ scene |
| `component_values` | ค่าของ component, material หรือ ScriptableObject |
| `find_objects` | หา object ตามชื่อ, component หรือ script |
| `asset_links` | asset ถูกใช้ที่ไหน หรือใช้อะไรบ้าง |
| `broken_links` | reference ที่เสีย |
| `odd_values` | เทียบ object ที่ควรเหมือนกันใน prefab หรือ scene แล้วบอกค่าที่มีไม่กี่ตัวต่างจากส่วนใหญ่ |
| `compile_check` | เช็ก compile ด้วย dotnet |
| `run_tests` | รันเทส EditMode และ PlayMode และบอกว่ามีไฟล์ไหนถูกเพิ่ม ลบ หรือเขียนระหว่างเทส (ไม่กู้คืนให้) |
| `change_preview` | เตรียมแก้ค่าใน prefab, scene, material หรือ `.asset` และแสดงบรรทัดที่จะเปลี่ยน ไม่เขียนไฟล์ |
| `change_apply` | เขียนตามที่เตรียมไว้ |
| `change_undo` | คืนไฟล์ก่อนแก้ ทั้งที่แก้ด้วย `change_apply` และ `run_csharp` |
| `play_mode` | เริ่มหรือหยุดเกม ถ้าโปรเจกต์ปิดอยู่จะเปิด Unity แบบย่อหน้าต่างให้ |
| `game_screenshot` | ถ่ายภาพ Game view พร้อม UI ถ่ายหลายขนาดจอ (`sizes`) หรือถ่ายต่อเนื่องให้เห็น animation (`frames`) รวมในแผ่นเดียวได้ |
| `ui_action` | ดูว่ากดอะไรได้ กดปุ่ม พิมพ์ในช่อง เลื่อน list วัดขนาดจริงของ UI |
| `console_log` | อ่าน error และข้อความใน Console พร้อมไฟล์และบรรทัด อ่านได้แม้ Unity ปิดไปแล้ว |
| `run_csharp` | รันโค้ด C# ใน Unity Editor สำหรับงานที่ tool อื่นทำไม่ได้ |
| `job_status`, `job_cancel` | ดูสถานะหรือยกเลิก compile, เทส การเปิดเกม และโค้ด C# ที่ยังไม่เริ่มรัน |

## การแก้ค่า
- แก้ได้: ตัวเลข, ข้อความ, เปิดปิด, enum (ใส่เป็นเลข) และ reference ส่วนอื่นของไฟล์เหมือนเดิมทุก byte
- ของใน prefab ซ้อนจะเก็บเป็น override ในไฟล์ที่แก้ ไม่แตะ prefab ต้นทาง
- AI ตัดสินเองว่าจะถามผู้ใช้ก่อนเขียนไหม (`ask_user`): สั่งชัดหรือฝากให้ทำเองจะไม่ถาม ต้องเดาหรือเกินที่สั่งจะถาม
- ไม่เขียนเมื่อไฟล์เปลี่ยนไปหลังดูตัวอย่าง หรือมีงานที่ยังไม่ save ในไฟล์นั้น ระหว่าง Play เขียน scene ไม่ได้ แต่ไฟล์อื่นเขียนได้
- ถ้า Unity เปิดอยู่ Unity จะโหลดไฟล์ใหม่ให้ Ctrl+Z ใน Unity ย้อนไม่ได้ ให้ใช้ `change_undo` ซึ่งเก็บไว้ 200 ครั้งล่าสุด หรือไม่เกิน 50 MB ต่อโปรเจกต์
- แก้ด้วย tool นี้ไม่ได้ ให้ใช้ `run_csharp`: เพิ่มหรือลบ object, component และช่องของ list, ช่องที่ยังไม่เคย save ลงไฟล์,
  list ของเลขจำนวนเต็มที่มาจาก prefab ซ้อน, ช่อง reference ว่างที่ไม่รู้ชนิด

## การเล่นเกม
- เกมต่อ server และใช้บัญชีตามที่โปรเจกต์ตั้งไว้ ควรใช้บัญชีทดสอบ
- ไม่เริ่มเมื่อมีงานยังไม่ save ใช้หรือหยุดเกมที่ผู้ใช้เริ่มเองได้เฉพาะเมื่อผู้ใช้สั่งชัดหรือตอบตกลงตอนถูกถาม (`ask_user`) ตกลงให้ใช้แล้วมีผลจนเกมนั้นจบ ถ้าหยุด สิ่งที่เล่นค้างไว้จะหาย
- เดินต่อได้แม้ Unity อยู่ข้างหลังหรือย่ออยู่ และไม่แตะเมาส์จริง
- Unity ที่ MCP เปิดเองจะปิดเมื่อ session จบ เว้นแต่ผู้ใช้เข้ามาใช้หน้าต่างนั้นแล้วหรือมีงานยังไม่ save
- กดได้เฉพาะสิ่งที่รับ event ของ UI (uGUI) ลาก, กดค้าง, คีย์บอร์ด และ UI Toolkit ยังไม่ได้

## การรันโค้ด C#
- โค้ดทำได้ทุกอย่างเท่าที่โปรแกรมบนเครื่องทำได้ รวมถึงนอกโปรเจกต์ ไม่มีกรงกั้น
- `change_undo` ย้อนไฟล์ใน `Assets` ที่โค้ดแก้ สร้าง ลบ หรือย้ายได้ โดยย้อนครบทุกไฟล์หรือไม่ย้อนเลย
  - ย้อนไม่ได้: ไฟล์นอก `Assets`, การเปลี่ยนที่เกิดระหว่างเล่นเกม, ส่วนที่เกิน 50 MB และไฟล์เดิมที่ git ไม่มี (โปรเจกต์ไม่ใช้ git หรือไฟล์อยู่ใน `.gitignore`) กรณีไฟล์ใน `Assets` จะบอกไว้ในผลลัพธ์
- AI ตัดสินเองว่าจะถามก่อนรันไหม (`ask_user`) ถ้าอยากให้ถามทุกครั้ง อย่าอนุญาต `run_csharp` ถาวรใน Claude Code
- เมื่อมีงานยังไม่ save หรือผู้ใช้กำลังเล่นเกมเอง จะรันเมื่อผู้ใช้ตกลงเท่านั้น (`beside_user`) โค้ดที่อาจ save หรือทำให้งานค้างหาย เช่น `SaveAssets` หรือเปิดฉากอื่น ต้องถามผู้ใช้ก่อนเสมอ
  รู้ได้เฉพาะโค้ดที่เรียกคำสั่งเหล่านั้นตรงๆ
- หยุดเองเมื่อเกินเวลา (ปกติ 30 วินาที) ยกเว้นโค้ดที่ค้างอยู่ในคำสั่งของ Unity เอง เช่นหน้าต่างถามยืนยัน
- Scene ที่โค้ดไม่ได้ save จะกลับเป็นเหมือนในไฟล์ และทุกครั้งจะบอกว่าไฟล์ไหนเปลี่ยน
- ใช้ได้เฉพาะ class ที่เป็น `public`

## Package ใน Unity
จำเป็นสำหรับการเล่นเกม ถ่ายภาพ อ่าน Console และรันโค้ด C# และเมื่อต้องการรันเทสหรือแก้ค่าขณะโปรเจกต์เปิดอยู่ใน Unity
Package ทำงานใน Editor เท่านั้น ไม่ save ไม่ทิ้งงาน และไม่หยุดเกมของผู้ใช้

หน้าต่าง `Window > CSUnityMCP`:
- ดูสถานะการเชื่อมต่อและเวอร์ชัน
- `Install server` วาง `.exe` ที่ `%LOCALAPPDATA%\csunitymcp\bin`
- `Check for updates` และ `Update to ...` อัปเดตทั้ง package และ `.exe` ส่วน session ที่เปิดอยู่ใช้ตัวเดิมต่อจนปิด
- `Copy MCP settings for this project` คัดลอกค่าสำหรับ `.mcp.json`

## ข้อจำกัด
- ของใน fbx, obj และ psd ที่วางเป็น prefab อ่านไม่ได้ จะบอกไว้ในคำตอบ
- ไม่อ่าน `Library/PackageCache` จึงแยกไม่ได้ว่า asset ที่หาไม่เจอถูกลบ หรืออยู่ใน package จะขึ้นว่า "unsure"
- `compile_check` ใช้ `.csproj` ที่ Unity สร้างไว้ และจะเตือนเมื่อมี `.cs` ที่ยังไม่อยู่ในนั้น
- ไฟล์ชั่วคราวทั้งหมดอยู่ที่ `%LOCALAPPDATA%\csunitymcp`

## สำหรับคนที่จะแก้โค้ด
ใช้ Rust 1.95 ขึ้นไป รัน `cargo build --release` จะได้ `target\release\csunitymcp.exe` และ `cargo test` สำหรับเทส

### ออกเวอร์ชันใหม่
1. แก้เลขเวอร์ชันใน `Cargo.toml` และ `unity/com.csunitymcp.testbridge/package.json` ให้ตรงกัน และแก้เลขในขั้นตอนติดตั้งของ `README.md` และ `README.th.md`
2. รัน `pack.ps1`
3. commit, ติด tag `vX.Y.Z` แล้ว push ทั้งคู่

## License
[MIT](LICENSE) ส่วน library ที่รวมอยู่ใน `.exe` ดูที่ [THIRD_PARTY_NOTICES.txt](unity/com.csunitymcp.testbridge/Server~/THIRD_PARTY_NOTICES.txt)
