<div align="center">

[**English**](README.md) · **ภาษาไทย**

<br />

<img src="icons/icon.png" alt="ไอคอน Fitgirl Grabber" width="80" height="80" />

# Fitgirl Grabber

**โปรแกรมช่วยดึงลิงก์และดาวน์โหลดไฟล์จาก FitGirl สำหรับ Windows ใช้งานง่าย โหลดเร็ว มีระบบโหลดความเร็วสูงในตัว พร้อมรองรับ MDM และ IDM**

<br />

<a href="https://github.com/rocket5555/fitgirl-grabber/releases/latest/download/Fitgirl.Grabber.exe">
  <img src="https://img.shields.io/badge/⬇%20ดาวน์โหลด%20Fitgirl%20Grabber%20(.exe)-Windows%2010%20%2F%2011%20(6%20MB)-7F00FF?style=for-the-badge" alt="ดาวน์โหลด Fitgirl Grabber (.exe)" />
</a>

<br /><br />

[![Release](https://img.shields.io/github/v/release/rocket5555/fitgirl-grabber?style=flat-square&color=7F00FF)](https://github.com/rocket5555/fitgirl-grabber/releases/latest)
[![Build](https://img.shields.io/github/actions/workflow/status/rocket5555/fitgirl-grabber/release.yml?branch=main&style=flat-square)](https://github.com/rocket5555/fitgirl-grabber/actions)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue?style=flat-square)](LICENSE)

<sub>คลิกเดียวโหลดไฟล์ .exe ทันที · ไม่ต้องติดตั้ง · ไม่ต้องลง VS Code หรือคอมไพล์เอง · เปิดใช้ได้เลย</sub>

</div>

> [!IMPORTANT]
> **ไม่เคยใช้ GitHub มาก่อน? อ่านตรงนี้ 10 วินาทีจบ!**
> - กดปุ่มสีม่วง **ดาวน์โหลด Fitgirl Grabber (.exe)** ด้านบน เพื่อโหลดตัวโปรแกรมพร้อมใช้งานทันที (หรือกดจากหน้า [**Releases**](https://github.com/rocket5555/fitgirl-grabber/releases/latest) ทางด้านขวา)
> - **ไม่ต้องกดปุ่มสีเขียว `<> Code` → `Download ZIP`** เพราะปุ่มนั้นเป็นไฟล์โค้ดดิบสำหรับนักพัฒนา ไม่ใช่ตัวโปรแกรมที่ใช้เปิดเล่นได้
> - **ไม่ต้องลง VS Code, Rust, Python หรือแม้แต่ IDM** โหลดไฟล์ `.exe` ไปดับเบิลคลิกเปิดใช้งานได้เลยทันที

---

## ตัวอย่างหน้าตาโปรแกรม

<table>
  <tr>
    <td><img src="docs/preview-dark.png" alt="Fitgirl Grabber โหมดมืด" /></td>
    <td><img src="docs/preview-light.png" alt="Fitgirl Grabber โหมดสว่าง ภาษาไทย" /></td>
  </tr>
  <tr>
    <td align="center"><sub><strong>โหมดมืด</strong> (ค่าเริ่มต้น) · English</sub></td>
    <td align="center"><sub><strong>โหมดสว่าง</strong> · ภาษาไทย</sub></td>
  </tr>
</table>

---

## วิธีใช้งานแบบง่ายสุดๆ (3 ขั้นตอน)

### 1. ดาวน์โหลดตัวโปรแกรม
กดปุ่ม [**ดาวน์โหลด Fitgirl Grabber (.exe)**](https://github.com/rocket5555/fitgirl-grabber/releases/latest/download/Fitgirl.Grabber.exe) เบราว์เซอร์จะโหลดไฟล์ **`Fitgirl.Grabber.exe`** (ขนาดประมาณ `6 MB`) ลงเครื่องให้ทันที

### 2. ดับเบิลคลิกเปิดใช้งานได้เลย
เอาไฟล์ `Fitgirl.Grabber.exe` ไปวางไว้ที่ไหนก็ได้ (หน้าจอ Desktop, โฟลเดอร์ Downloads ฯลฯ) แล้วดับเบิลคลิกเปิดได้เลย ไม่ต้องกด Next ติดตั้งให้ยุ่งยาก

> [!NOTE]
> **ถ้า Windows เด้งหน้าต่างสีฟ้า "Windows protected your PC" (Windows ปกป้องพีซีของคุณ):**
> เป็นเรื่องปกติของโปรแกรมฟรีแบบ Open-Source ที่ไม่ได้ซื้อใบรับรองแบบเสียเงินรายปี วิธีเปิดใช้งานคือ:
> 1. กดคำว่า **More info** *(ข้อมูลเพิ่มเติม)*
> 2. กดปุ่ม **Run anyway** *(เรียกใช้ต่อไป)*
>
> ไฟล์ `.exe` ทุกเวอร์ชันถูก Build อัตโนมัติจากซอร์สโค้ดสาธารณะในหน้านี้โดยตรงบนเซิร์ฟเวอร์ของ GitHub ([ตรวจสอบประวัติการ Build ได้ที่นี่](https://github.com/rocket5555/fitgirl-grabber/actions)) พร้อมไฟล์เช็คค่า `SHA256SUMS.txt` ให้ตรวจสอบได้ทุกครั้ง

### 3. วางลิงก์แล้วกดดาวน์โหลด
1. ในหน้าเว็บเกม FitGirl ให้คลิกขวาที่ **`Filehoster: FuckingFast`** แล้วกด **คัดลอกลิงก์** *(หรือจะก๊อปลิงก์หน้าเว็บเกมมาวางตรงๆ เลยก็ได้ โปรแกรมจะดึงลิงก์ให้เองอัตโนมัติ)*
2. กดปุ่ม **วาง** ในโปรแกรม (หรือกด `Ctrl+V`)
3. เลือก **ไฟล์ภาษาเสริม** หรือ **ไฟล์เสริม** ที่ต้องการ (โปรแกรมข้ามไฟล์เสริมที่ไม่จำเป็นให้อัตโนมัติเพื่อประหยัดพื้นที่)
4. เลือกวิธีดาวน์โหลดที่ต้องการ:
   - **ในตัว (Built-in)** *(แนะนำ! โหลดแรงเต็มสปีดได้เลยโดยไม่ต้องลงโปรแกรมเสริม หยุดพักและโหลดต่อได้ตลอด)*
   - **MDM** *(Mister Download Manager)*
   - **IDM** *(Internet Download Manager)*
5. กดปุ่ม **ดาวน์โหลด** แล้วรอเล่นได้เลย!

---

## จุดเด่นของโปรแกรม

- **เปิดแล้วใช้ได้ทันที:** ไฟล์เดียวขนาดประมาณ `6 MB` ไม่ต้องลง Python, Node.js หรือส่วนเสริมเบราว์เซอร์ และไม่มีหน้าต่าง Chrome เด้งกวนใจ
- **ระบบโหลดในตัวความเร็วสูง:** แบ่งท่อโหลดหลายเส้นพร้อมกัน เขียนลงดิสก์ตรงจุด (ไม่ค้างตอน 99% เพื่อรวมไฟล์) หยุดพักและโหลดต่อได้ตลอดเวลา ต่ออายุลิงก์ที่หมดอายุให้อัตโนมัติ และปรับจำนวนไฟล์ที่โหลดพร้อมกันแบบอัตโนมัติ (`อัตโนมัติ` หรือเลือกเอง `1–5` ไฟล์)
- **เชื่อมกับ MDM และ IDM ได้ทันที:** ค้นหาโปรแกรม Mister Download Manager และ IDM ให้อัตโนมัติ ส่งเข้าคิวแบบเงียบๆ ไม่เด้งป๊อปอัป เลือกโหลดพร้อมกัน `1–5` ไฟล์ได้ทั้งคู่ พร้อมแสดงเปอร์เซ็นต์รวม
- **บอกขนาดไฟล์รวม + เตือนพื้นที่ไม่พอแบบไม่รบกวน:** คำนวณขนาดดาวน์โหลดรวมให้ทันทีตามไฟล์ที่ติ๊กเลือก และขึ้นแถบเตือนพร้อมปุ่ม **เปลี่ยนโฟลเดอร์** ในคลิกเดียวถ้าพื้นที่ในไดรฟ์ไม่พอ
- **รองรับภาษาไทยเต็มรูปแบบ:** ออกแบบสไตล์ Liquid Glass ทั้ง **โหมดมืด** และ **โหมดสว่าง** ใช้ฟอนต์ Prompt อ่านง่าย สลับภาษาอังกฤษ/ไทยได้ทันที รองรับปุ่มเมาส์ข้าง **M4 / M5** ย้อนกลับ/ไปข้างหน้า และรองรับทุกขนาดจอตั้งแต่ `900p` ถึง `8K`

---

## คำถามที่พบบ่อย

<details>
<summary><strong>ไม่มี IDM หรือ MDM ในเครื่อง ใช้โปรแกรมนี้ได้ไหม?</strong></summary>

ได้แน่นอน! โปรแกรมตั้งค่าเริ่มต้นเป็นระบบ **ในตัว (Built-in)** ซึ่งดาวน์โหลดได้เร็วเต็มสปีดโดยไม่ต้องลงโปรแกรมอื่นเพิ่มเลย แต่ถ้ามี **MDM** หรือ **IDM** อยู่แล้วก็กดสลับไปใช้ได้ในคลิกเดียว
</details>

<details>
<summary><strong>ถ้าโปรแกรมขึ้นแจ้งว่า "ต้องยืนยันตัวตนกับเว็บสักครู่" คืออะไร?</strong></summary>

บางครั้งเว็บฝากไฟล์จะขอให้ยืนยันว่าเป็นคนใช้งานจริง โปรแกรมจะขออนุญาตคุณก่อนแล้วเปิดหน้าต่างยืนยันขึ้นมาหนึ่งครั้ง พอยืนยันผ่านแล้วโปรแกรมจะดึงลิงก์และโหลดต่อให้เองอัตโนมัติ
</details>

<details>
<summary><strong>ไฟล์ที่โหลดเสร็จแล้วไปเก็บไว้ที่ไหน?</strong></summary>

ค่าเริ่มต้นจะเก็บไว้ที่ `Downloads\Fitgirl Downloads\<ชื่อเกม>` คุณสามารถเปลี่ยนโฟลเดอร์ได้ตลอดเวลาโดยกดที่ชื่อโฟลเดอร์ในโปรแกรม และกดปุ่ม **โฟลเดอร์** เพื่อเปิดดูไฟล์ได้ทันที
</details>

<details>
<summary><strong>ดับเบิลคลิกแล้วไม่เปิดบน Windows 10 เวอร์ชันเก่ามาก</strong></summary>

Windows 11 และ Windows 10 ที่อัปเดตแล้วจะมี WebView2 ติดมากับเครื่องอยู่แล้ว แต่ถ้าใช้ Windows 10 รุ่นเก่าหรือรุ่นตัดแต่ง ให้ติดตั้ง [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) (Evergreen Bootstrapper) ฟรีจาก Microsoft แค่ครั้งเดียว แล้วเปิดโปรแกรมใหม่ได้เลย
</details>

---

<details>
<summary><strong>สำหรับนักพัฒนาเท่านั้น: วิธี Build จากซอร์สโค้ด</strong></summary>

ผู้ใช้งานทั่วไป **ไม่ต้องทำขั้นตอนนี้** กดโหลดไฟล์ [`Fitgirl.Grabber.exe`](https://github.com/rocket5555/fitgirl-grabber/releases/latest/download/Fitgirl.Grabber.exe) ด้านบนไปใช้งานได้เลย

### สิ่งที่ต้องมี
- [Rust (stable)](https://rustup.rs/)
- Windows 10 / 11 พร้อม WebView2 Runtime

### คำสั่ง
```powershell
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
# ไฟล์ที่ได้จะอยู่ที่: target\release\fitgirl_grabber.exe
```
</details>

---

## สัญญาอนุญาต (License)

เผยแพร่ภายใต้สัญญาอนุญาต [MIT License](LICENSE)
