//! 캡처 이미지를 CF_DIB 형식으로 클립보드에 올린다.
//!
//! 파일 경로가 아니라 비트맵 자체를 올리므로 문서 편집기나 채팅창에 바로 붙여넣을 수 있다.

use image::RgbaImage;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_RGB};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::CF_DIB;

/// 클립보드는 전역 락이라 열었으면 무슨 일이 있어도 닫아야 한다.
struct ClipboardGuard;

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

/// RGBA 이미지를 CF_DIB(32bpp, bottom-up BGRA)로 변환해 클립보드에 넣는다.
pub fn copy_image(image: &RgbaImage) -> Result<(), String> {
    let width = image.width() as i32;
    let height = image.height() as i32;
    if width == 0 || height == 0 {
        return Err("빈 이미지는 복사할 수 없습니다".into());
    }

    let header_size = std::mem::size_of::<BITMAPINFOHEADER>();
    let pixels_size = (width as usize) * (height as usize) * 4;
    let total = header_size + pixels_size;

    unsafe {
        let hglobal: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, total).map_err(|e| e.to_string())?;

        // 여기서부터 실패하면 아직 클립보드 소유권이 없으므로 우리가 직접 해제해야 한다.
        let locked = GlobalLock(hglobal);
        if locked.is_null() {
            let _ = GlobalFree(hglobal);
            return Err("클립보드 메모리 잠금에 실패했습니다".into());
        }

        let header = BITMAPINFOHEADER {
            biSize: header_size as u32,
            biWidth: width,
            // 양수 = bottom-up. CF_DIB의 관례라 대부분의 앱이 이 형태를 기대한다.
            biHeight: height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: pixels_size as u32,
            ..Default::default()
        };
        std::ptr::write_unaligned(locked as *mut BITMAPINFOHEADER, header);

        // RGBA(top-down) → BGRA(bottom-up)
        let pixel_base = (locked as *mut u8).add(header_size);
        for y in 0..height as usize {
            let source_row = image
                .as_raw()
                .as_ptr()
                .add(y * width as usize * 4);
            let dest_row = pixel_base.add((height as usize - 1 - y) * width as usize * 4);
            for x in 0..width as usize {
                let s = source_row.add(x * 4);
                let d = dest_row.add(x * 4);
                *d = *s.add(2); // B
                *d.add(1) = *s.add(1); // G
                *d.add(2) = *s; // R
                *d.add(3) = *s.add(3); // A
            }
        }
        let _ = GlobalUnlock(hglobal);

        OpenClipboard(None).map_err(|e| {
            let _ = GlobalFree(hglobal);
            format!("클립보드를 열지 못했습니다: {e}")
        })?;
        let _guard = ClipboardGuard;

        EmptyClipboard().map_err(|e| e.to_string())?;

        // 성공하면 메모리 소유권이 클립보드로 넘어가므로 우리는 더 이상 손대면 안 된다.
        SetClipboardData(CF_DIB.0 as u32, HANDLE(hglobal.0)).map_err(|e| {
            let _ = GlobalFree(hglobal);
            format!("클립보드 데이터 설정에 실패했습니다: {e}")
        })?;

        Ok(())
    }
}
