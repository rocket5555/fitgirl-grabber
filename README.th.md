<div align="center">

[**English**](README.md) · **ภาษาไทย**

<br />

<img src="icons/icon.png" alt="ไอคอน Fitgirl Grabber" width="80" height="80" />

# Fitgirl Grabber

**โปรแกรมช่วยดึงลิงก์และโหลดไฟล์จาก FitGirl บน Windows โหลดเร็วในตัว ไม่ต้องลง IDM ก็ใช้ได้ (หรือจะส่งเข้า MDM / IDM ก็ได้เหมือนกัน)**

<br />

<a href="https://github.com/rocket5555/fitgirl-grabber/releases/latest/download/Fitgirl.Grabber.exe">
  <img src="https://img.shields.io/badge/⬇%20ดาวน์โหลด%20Fitgirl%20Grabber%20(.exe)-Windows%2010%20%2F%2011%20(6%20MB)-7F00FF?style=for-the-badge" alt="ดาวน์โหลด Fitgirl Grabber (.exe)" />
</a>

<br /><br />

[![Release](https://img.shields.io/github/v/release/rocket5555/fitgirl-grabber?style=flat-square&color=7F00FF)](https://github.com/rocket5555/fitgirl-grabber/releases/latest)
[![Build](https://img.shields.io/github/actions/workflow/status/rocket5555/fitgirl-grabber/release.yml?branch=main&style=flat-square)](https://github.com/rocket5555/fitgirl-grabber/actions)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue?style=flat-square)](LICENSE)

<sub>กดแล้วโหลดไฟล์ .exe ทันที · ไม่ต้องติดตั้ง · ไม่ต้องลง VS Code หรือคอมไพล์เอง · เปิดใช้ได้เลย</sub>

</div>

> [!IMPORTANT]
> **สำหรับคนที่ไม่เคยใช้ GitHub:**
> - กดปุ่มสีม่วง **ดาวน์โหลด Fitgirl Grabber (.exe)** ด้านบนได้เลย จะได้ไฟล์โปรแกรมพร้อมใช้ทันที (หรือกดโหลดจากหน้า [**Releases**](https://github.com/rocket5555/fitgirl-grabber/releases/latest) ด้านขวาก็ได้)
> - **อย่ากดปุ่มสีเขียว `<> Code` → `Download ZIP`** นะครับ อันนั้นเป็นแค่ไฟล์ซอร์สโค้ดสำหรับคนเขียนโปรแกรม ไม่ใช่ตัวแอป
> - ไม่ต้องลง VS Code, Rust, Python หรือ IDM โหลดไฟล์ `.exe` เสร็จแล้วดับเบิลคลิกเปิดใช้ได้เลย

---

## หน้าตาโปรแกรม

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

## วิธีใช้งาน (3 ขั้นตอน)

### 1. ดาวน์โหลดโปรแกรม
กดปุ่ม [**ดาวน์โหลด Fitgirl Grabber (.exe)**](https://github.com/rocket5555/fitgirl-grabber/releases/latest/download/Fitgirl.Grabber.exe) ด้านบน จะได้ไฟล์ **`Fitgirl.Grabber.exe`** (ประมาณ `6 MB`) ลงเครื่องทันที

### 2. ดับเบิลคลิกเปิดใช้งาน
เอาไฟล์ `Fitgirl.Grabber.exe` ไปวางไว้หน้า Desktop หรือโฟลเดอร์ไหนก็ได้ แล้วดับเบิลคลิกเปิดได้เลย ไม่ต้องติดตั้ง

> [!NOTE]
> **ถ้า Windows ขึ้นจอฟ้า "Windows protected your PC":**
> เป็นเรื่องปกติครับ เพราะเป็นโปรแกรมฟรีที่ยังไม่ได้ซื้อใบรับรองกับ Microsoft
> 1. กด **More info** *(ข้อมูลเพิ่มเติม)*
> 2. กด **Run anyway** *(เรียกใช้ต่อไป)*
>
> ไฟล์ `.exe` ทุกเวอร์ชันให้ GitHub Build จากโค้ดในหน้านี้โดยตรง ([ดูประวัติการ Build](https://github.com/rocket5555/fitgirl-grabber/actions)) พร้อมไฟล์ `SHA256SUMS.txt` ให้เช็คความถูกต้องได้ตลอด

### 3. วางลิงก์แล้วกดโหลด
1. ในหน้าเว็บ FitGirl คลิกขวาที่ **`Filehoster: FuckingFast`** แล้วกด **คัดลอกลิงก์** *(หรือจะก๊อปลิงก์หน้าเว็บเกมมาวางเลยก็ได้ โปรแกรมหาลิงก์ให้เอง)*
2. กดปุ่ม **วาง** ในโปรแกรม (หรือกด `Ctrl+V`)
3. เลือก **ไฟล์ภาษา** หรือ **ไฟล์เสริม** ตามต้องการ (ไฟล์เสริมที่ไม่จำเป็น โปรแกรมจะไม่ติ๊กไว้ให้ตั้งแต่แรก)
4. เลือกว่าจะโหลดด้วยวิธีไหน:
   - **ในตัว (Built-in)** *(แนะนำ: ใช้ได้เลยไม่ต้องลงโปรแกรมเพิ่ม หยุดพักแล้วโหลดต่อเมื่อไหร่ก็ได้)*
   - **MDM** *(Mister Download Manager)*
   - **IDM** *(Internet Download Manager)*
5. กด **ดาวน์โหลด** แค่นี้เลยครับ

---

## ความสามารถหลัก

- **โหลดเสร็จใช้ได้เลย:** ไฟล์ `.exe` ไฟล์เดียวประมาณ `6 MB` ไม่ต้องลง Python, Node.js หรือส่วนเสริมเบราว์เซอร์ และไม่มีหน้าต่าง Chrome เด้งกวนใจ
- **ระบบโหลดในตัวความเร็วสูง:** ดึงไฟล์หลายเส้นพร้อมกัน โหลดเสร็จแล้วไม่ต้องรอรวมไฟล์ตอน 99% หยุดพักแล้วกลับมาโหลดต่อเมื่อไหร่ก็ได้ ต่ออายุลิงก์ที่หมดอายุให้อัตโนมัติ และปรับจำนวนไฟล์ที่โหลดพร้อมกันให้เอง (`อัตโนมัติ` หรือเลือกเอง `1–5` ไฟล์)
- **ใช้คู่กับ MDM และ IDM ได้ทันที:** หาโปรแกรม Mister Download Manager กับ IDM ให้เอง ส่งเข้าคิวแบบเงียบๆ ไม่เด้งหน้าต่างถาม ตั้งให้โหลดพร้อมกัน `1–5` ไฟล์ได้ทั้งคู่ พร้อมแถบเปอร์เซ็นต์รวม
- **โชว์ขนาดรวม + เตือนเมื่อพื้นที่ไม่พอ:** คำนวณขนาดไฟล์ที่เลือกให้เห็นทันที ถ้าไดรฟ์เหลือที่ไม่พอจะมีแถบเตือนพร้อมปุ่ม **เปลี่ยนโฟลเดอร์** ให้กดย้ายได้เลย
- **หน้าตาเรียบง่าย ใช้ถนัดทั้งไทย-อังกฤษ:** สไตล์ Liquid Glass มีทั้งโหมดมืดและโหมดสว่าง ใช้ฟอนต์ Prompt อ่านสบายตา สลับภาษาไทย/อังกฤษได้ทันที รองรับปุ่มเมาส์ข้าง **M4 / M5** ย้อนกลับ/ไปข้างหน้า และปรับขนาดสวยทุกจอตั้งแต่ `900p` ถึง `8K`

---

## คำถามที่พบบ่อย

<details>
<summary><strong>ไม่มี IDM หรือ MDM ใช้ได้ไหม?</strong></summary>

ใช้ได้เลยครับ ค่าเริ่มต้นโปรแกรมจะใช้ระบบ **ในตัว (Built-in)** ซึ่งโหลดได้เต็มสปีดอยู่แล้ว ไม่ต้องลงอะไรเพิ่ม แต่ถ้ามี **MDM** หรือ **IDM** อยู่แล้วก็กดสลับไปใช้ได้ทันที
</details>

<details>
<summary><strong>ถ้าโปรแกรมขึ้นว่าต้องยืนยันตัวตนกับเว็บ (Verify) ต้องทำยังไง?</strong></summary>

บางจังหวะเว็บฝากไฟล์จะให้กดยืนยันว่าเป็นคนใช้งานจริง โปรแกรมจะถามก่อนแล้วเปิดหน้าต่างขึ้นมาให้กดยืนยันรอบเดียว พอยืนยันเสร็จโปรแกรมจะโหลดต่อให้เองครับ
</details>

<details>
<summary><strong>ไฟล์ที่โหลดเสร็จแล้วไปอยู่ไหน?</strong></summary>

ค่าเริ่มต้นจะอยู่ใน `Downloads\Fitgirl Downloads\<ชื่อเกม>` กดเปลี่ยนโฟลเดอร์ได้ตลอดเวลา และกดปุ่ม **โฟลเดอร์** เพื่อเปิดดูได้เลย
</details>

<details>
<summary><strong>ดับเบิลคลิกแล้วโปรแกรมไม่เปิด (Windows 10 รุ่นเก่า)</strong></summary>

Windows 11 และ Windows 10 ทั่วไปมี WebView2 อยู่แล้ว แต่ถ้าใช้ Windows 10 รุ่นเก่ามากหรือรุ่นที่ตัดฟีเจอร์ออก ให้ลง [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) (Evergreen Bootstrapper) ฟรีจาก Microsoft รอบเดียว แล้วเปิดใหม่ได้เลยครับ
</details>

---

<details>
<summary><strong>สำหรับนักพัฒนา: วิธี Build จากซอร์สโค้ด</strong></summary>

คนใช้งานทั่วไป **ไม่ต้องทำส่วนนี้ครับ** กดโหลดไฟล์ [`Fitgirl.Grabber.exe`](https://github.com/rocket5555/fitgirl-grabber/releases/latest/download/Fitgirl.Grabber.exe) ด้านบนไปเปิดใช้ได้เลย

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

## License

เผยแพร่ภายใต้ [MIT License](LICENSE)
