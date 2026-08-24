//! 가상 화면(모든 모니터를 감싸는 사각형) 전체를 GDI로 한 번에 캡처한다.
//!
//! 핫키를 누른 순간의 화면을 "얼려서" 들고 있다가, 오버레이는 그 얼린 비트맵을
//! 배경으로 보여주고 선택이 끝나면 같은 비트맵에서 잘라낸다. 이렇게 하면
//! 오버레이 자신이 캡처에 찍히지 않고, 선택하는 동안 화면이 바뀌어도 결과가 흔들리지 않는다.

use image::RgbaImage;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS,
    HGDIOBJ, ROP_CODE, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

/// 얼려둔 가상 화면 스냅샷. 좌표는 전부 물리 픽셀.
#[derive(Clone)]
pub struct Snapshot {
    pub image: RgbaImage,
    /// 가상 화면 좌상단의 데스크톱 좌표 (왼쪽/위쪽 모니터가 있으면 음수)
    pub origin_x: i32,
    pub origin_y: i32,
}

impl Snapshot {
    pub fn width(&self) -> u32 {
        self.image.width()
    }
    pub fn height(&self) -> u32 {
        self.image.height()
    }
}

/// 가상 화면의 위치와 크기 (물리 픽셀).
///
/// 프로세스가 Per-Monitor-V2 DPI aware일 때만 물리 픽셀이 나온다.
/// Tauri 2는 매니페스트로 이미 그렇게 설정해 준다.
pub fn virtual_screen_rect() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

/// GDI 핸들을 스코프 밖에서 반드시 정리하기 위한 가드.
/// 중간에 `?`로 빠져나가도 누수되지 않는다.
struct Gdi {
    screen_dc: windows::Win32::Graphics::Gdi::HDC,
    mem_dc: windows::Win32::Graphics::Gdi::HDC,
    bitmap: windows::Win32::Graphics::Gdi::HBITMAP,
    previous: HGDIOBJ,
}

impl Drop for Gdi {
    fn drop(&mut self) {
        unsafe {
            if !self.previous.is_invalid() {
                SelectObject(self.mem_dc, self.previous);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap);
            }
            if !self.mem_dc.is_invalid() {
                let _ = DeleteDC(self.mem_dc);
            }
            if !self.screen_dc.is_invalid() {
                ReleaseDC(HWND(std::ptr::null_mut()), self.screen_dc);
            }
        }
    }
}

/// 가상 화면 전체를 캡처한다.
pub fn capture_virtual_screen() -> Result<Snapshot, String> {
    let (origin_x, origin_y, width, height) = virtual_screen_rect();
    if width <= 0 || height <= 0 {
        return Err(format!("가상 화면 크기가 잘못되었습니다: {width}x{height}"));
    }

    unsafe {
        let screen_dc = GetDC(HWND(std::ptr::null_mut()));
        if screen_dc.is_invalid() {
            return Err("화면 DC를 가져오지 못했습니다".into());
        }

        let mut gdi = Gdi {
            screen_dc,
            mem_dc: CreateCompatibleDC(screen_dc),
            bitmap: CreateCompatibleBitmap(screen_dc, width, height),
            previous: HGDIOBJ::default(),
        };

        if gdi.mem_dc.is_invalid() || gdi.bitmap.is_invalid() {
            return Err("호환 DC/비트맵 생성에 실패했습니다".into());
        }
        gdi.previous = SelectObject(gdi.mem_dc, gdi.bitmap);

        // CAPTUREBLT: 레이어드 창(투명 창 등)까지 포함해서 화면에 보이는 그대로 긁어온다.
        BitBlt(
            gdi.mem_dc,
            0,
            0,
            width,
            height,
            gdi.screen_dc,
            origin_x,
            origin_y,
            ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0),
        )
        .map_err(|e| format!("BitBlt 실패: {e}"))?;

        // biHeight를 음수로 주면 top-down(첫 줄이 화면 맨 윗줄) DIB으로 받는다.
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut buffer = vec![0u8; (width as usize) * (height as usize) * 4];
        let copied = GetDIBits(
            gdi.mem_dc,
            gdi.bitmap,
            0,
            height as u32,
            Some(buffer.as_mut_ptr() as *mut std::ffi::c_void),
            &mut info,
            DIB_RGB_COLORS,
        );
        if copied == 0 {
            return Err("GetDIBits 실패".into());
        }

        // GDI는 BGRA로 주고, 화면 캡처의 알파 채널은 의미가 없으므로 255로 채운다.
        for px in buffer.chunks_exact_mut(4) {
            px.swap(0, 2);
            px[3] = 255;
        }

        let image = RgbaImage::from_raw(width as u32, height as u32, buffer)
            .ok_or("버퍼 크기가 이미지와 맞지 않습니다")?;

        Ok(Snapshot {
            image,
            origin_x,
            origin_y,
        })
    }
}

/// RGBA 이미지를 PNG 바이트로 인코딩한다.
pub fn encode_png(image: &RgbaImage) -> Result<Vec<u8>, String> {
    let mut out = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| format!("PNG 인코딩 실패: {e}"))?;
    Ok(out.into_inner())
}

/// PNG 바이트를 `<img src=...>`에 바로 물릴 수 있는 data URL로 만든다.
pub fn png_data_url(png: &[u8]) -> String {
    use base64::Engine;
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(png)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 실제 화면을 캡처해 본다. 대화형 데스크톱 세션이 있어야 하므로 기본으로는 건너뛴다.
    /// 확인하려면: `cargo test --bin float -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn captures_a_plausible_screen() {
        let snapshot = capture_virtual_screen().expect("가상 화면 캡처 실패");

        let (_, _, w, h) = virtual_screen_rect();
        assert_eq!(snapshot.width(), w as u32);
        assert_eq!(snapshot.height(), h as u32);

        // 완전히 단색이면 DC/BitBlt가 조용히 실패해 빈 비트맵을 준 것이다.
        let pixels = snapshot.image.as_raw();
        let first = &pixels[0..3];
        let uniform = pixels.chunks_exact(4).all(|px| px[0..3] == *first);
        assert!(!uniform, "캡처 결과가 단색입니다 — 실제로 찍히지 않았습니다");

        // 알파는 전부 불투명해야 한다.
        assert!(pixels.chunks_exact(4).all(|px| px[3] == 255));

        let png = encode_png(&snapshot.image).expect("PNG 인코딩 실패");
        assert_eq!(&png[1..4], b"PNG");
        eprintln!(
            "캡처 성공: {}x{} @ ({}, {}), PNG {} bytes",
            snapshot.width(),
            snapshot.height(),
            snapshot.origin_x,
            snapshot.origin_y,
            png.len()
        );
    }
}
