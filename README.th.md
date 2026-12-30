<div align="center">

[**English**](README.md) · **ภาษาไทย**

<img src="icons/icon.png" alt="Fitgirl Grabber" width="72" height="72" />

# Fitgirl Grabber

**โปรแกรมช่วยโหลดไฟล์จาก FitGirl บน Windows โหลดเร็วทะลุจอ ไม่ต้องง้อ IDM ก็ใช้ได้**

<a href="https://github.com/rocket5555/fitgirl-grabber/releases/latest/download/Fitgirl.Grabber.exe">
  <img src="https://img.shields.io/badge/⬇%20ดาวน์โหลด%20.exe-Windows%2010%20%2F%2011%20(6%20MB)-7F00FF?style=for-the-badge" alt="ดาวน์โหลด Fitgirl Grabber (.exe)" />
</a>

<br />

<sub>กดปุ่มม่วงด้านบนโหลดไฟล์ <code>.exe</code> ไปเปิดได้เลย (อย่าเผลอไปกดปุ่มเขียว <code>Code → Download ZIP</code> นะ เดี๋ยวได้แต่โค้ด)</sub>

</div>

<br />

<p align="center">
  <img src="docs/preview-dark.png" alt="โหมดมืด (ภาษาอังกฤษ)" width="100%" />
</p>
<p align="center">
  <img src="docs/preview-light.png" alt="โหมดสว่าง (ภาษาไทย)" width="100%" />
</p>

## วิธีใช้ 3 คลิกจบ

1. **โหลดเสร็จแล้วดับเบิลคลิกเปิด** `Fitgirl.Grabber.exe` *(ถ้า Windows ถาม กด **More info → Run anyway**)*
2. **ก๊อปลิงก์** หน้าเกม FitGirl หรือ **FuckingFast** แล้วกด `Ctrl+V` วางลงไปเลย
3. **กดดาวน์โหลด** แล้วไปหาอะไรกิน อย่าลืมกลับมาเช็คด้วย

## ทำไมต้องใช้?

- **โหลดแรงในตัว ไม่ง้อ IDM:** โหลดเต็มสปีดตั้งแต่เปิดใช้ หยุดโหลดแล้วมาโหลดต่อตอนไหนก็ได้
- **สาย MDM / IDM ก็ใช้ได้:** กดสลับได้เลยในคลิกเดียว เลือกโหลดพร้อมกันทีละ 1 ถึง 5 ไฟล์
- **มาเดี๋ยวพี่เลือกให้:** โปรแกรมจะข้ามไฟล์เสริมที่ไม่จำเป็นให้อัตโนมัติ โชว์ขนาดที่ต้องโหลดทั้งหมด และเตือนให้ก่อนถ้าความจุใกล้เต็ม
- **ไฟล์เบาจนนึกว่าไม่ได้โหลดมา:** ไฟล์เดียวไม่ต้องติดตั้ง สวยน่าใช้ทั้งโหมดมืด/สว่าง พร้อมเมนูไทย-อังกฤษ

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
