<div align="center">

[**English**](README.md) · **ภาษาไทย**

<img src="icons/icon.png" alt="Fitgirl Grabber" width="72" height="72" />

# Fitgirl Grabber

**โปรแกรมช่วยโหลดไฟล์จาก FitGirl บน Windows โหลดเร็วในตัว ไม่ต้องมี IDM ก็ใช้ได้**

<a href="https://github.com/rocket5555/fitgirl-grabber/releases/latest/download/Fitgirl.Grabber.exe">
  <img src="https://img.shields.io/badge/⬇%20ดาวน์โหลด%20.exe-Windows%2010%20%2F%2011%20(6%20MB)-7F00FF?style=for-the-badge" alt="ดาวน์โหลด Fitgirl Grabber (.exe)" />
</a>

<br />

<sub>กดปุ่มสีม่วงด้านบนเพื่อโหลดได้เลย (ไม่ต้องกดปุ่มสีเขียว <code>Code → Download ZIP</code>)</sub>

</div>

<br />

<table>
  <tr>
    <td><img src="docs/preview-dark.png" alt="โหมดมืด" /></td>
    <td><img src="docs/preview-light.png" alt="โหมดสว่าง ภาษาไทย" /></td>
  </tr>
</table>

## วิธีใช้

1. **โหลดแล้วดับเบิลคลิกเปิด** `Fitgirl.Grabber.exe` *(ถ้า Windows ถาม กด **More info → Run anyway**)*
2. **ก๊อปลิงก์** หน้าเกม FitGirl หรือ **FuckingFast** แล้วกด `Ctrl+V` ในโปรแกรม
3. **กดดาวน์โหลด** จบ!

## จุดเด่น

- **โหลดเร็วในตัว** ใช้ได้เลยไม่ต้องลงโปรแกรมอื่นเพิ่ม (หยุดพักแล้วโหลดต่อได้)
- **รองรับ MDM และ IDM** สลับใช้งานได้ในคลิกเดียว โหลดพร้อมกัน 1 ถึง 5 ไฟล์
- **เลือกไฟล์ง่าย** ข้ามไฟล์เสริมให้อัตโนมัติ โชว์ขนาดรวม และเตือนถ้าพื้นที่ไดรฟ์ไม่พอ
- **ไฟล์เดียว 6 MB** ไม่ต้องติดตั้ง มีโหมดมืด/สว่าง และภาษาไทย/อังกฤษ

---

<details>
<summary><strong>คำถามที่พบบ่อย / แก้ปัญหาเบื้องต้น</strong></summary>

- **ไม่มี IDM หรือ MDM ใช้ได้ไหม?** ได้เลยครับ ใช้โหมดในตัวโหลดเต็มสปีดได้ทันที
- **ไฟล์เซฟไว้ไหน?** `Downloads\Fitgirl Downloads\<ชื่อเกม>` (เปลี่ยนโฟลเดอร์ได้ตลอด)
- **ขึ้นให้ยืนยันตัวตนกับเว็บ?** ปกติครับ กดยืนยันรอบเดียวแล้วโปรแกรมจะโหลดต่อให้เอง
- **Windows 10 รุ่นเก่าเปิดไม่ขึ้น?** ลง [Microsoft Edge WebView2](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) รอบเดียวแล้วเปิดใหม่ครับ
</details>

<details>
<summary><strong>สำหรับนักพัฒนา: Build จากซอร์สโค้ด</strong></summary>

ต้องมี [Rust](https://rustup.rs/) บน Windows:
```powershell
cargo test
cargo build --release
```
ไฟล์ Release ทุกเวอร์ชันสร้างอัตโนมัติผ่าน [GitHub Actions](https://github.com/rocket5555/fitgirl-grabber/actions) · [MIT License](LICENSE)
</details>
