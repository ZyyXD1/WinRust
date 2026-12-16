use super::*;

pub(crate) fn source_px(px: i32) -> i32 {
    [48, 64, 96, 128, 256].into_iter().find(|&s| s >= 2 * px).unwrap_or(256)
}

fn premultiply(px: &mut [u8], straight: bool, mask: Option<&[u8]>) {
    if px.chunks_exact(4).all(|p| p[3] == 0) {
        for (i, p) in px.chunks_exact_mut(4).enumerate() {
            if mask.and_then(|m| m.get(i * 4)).is_some_and(|&v| v != 0) {
                p.fill(0);
            } else {
                p[3] = 255;
            }
        }
        return;
    }
    if straight || px.chunks_exact(4).any(|p| p[0].max(p[1]).max(p[2]) > p[3]) {
        for p in px.chunks_exact_mut(4) {
            let a = p[3] as u32;
            for c in &mut p[..3] {
                *c = ((*c as u32 * a + 127) / 255) as u8;
            }
        }
    }
}

fn unpremultiply(px: &mut [u8]) {
    for p in px.chunks_exact_mut(4) {
        let a = p[3] as u32;
        for c in &mut p[..3] {
            *c = if a == 0 { 0 } else { ((*c as u32 * 255 + a / 2) / a).min(255) as u8 };
        }
    }
}

fn resample(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let spans = |s: usize, d: usize| -> Vec<Vec<(usize, u64)>> {
        (0..d)
            .map(|x| {
                let (a, b) = (x * s, (x + 1) * s);
                (a / d..b.div_ceil(d)).map(|i| (i, (b.min((i + 1) * d) - a.max(i * d)) as u64)).collect()
            })
            .collect()
    };
    let (xs, ys) = (spans(sw, dw), spans(sh, dh));
    let total = (sw * sh) as u64;
    let mut out = vec![0u8; dw * dh * 4];
    for (y, row) in ys.iter().enumerate() {
        for (x, col) in xs.iter().enumerate() {
            let mut sum = [0u64; 4];
            for &(sy, wy) in row {
                for &(sx, wx) in col {
                    let p = &src[(sy * sw + sx) * 4..][..4];
                    for c in 0..4 {
                        sum[c] += p[c] as u64 * wx * wy;
                    }
                }
            }
            for c in 0..4 {
                out[(y * dw + x) * 4 + c] = ((sum[c] + total / 2) / total) as u8;
            }
        }
    }
    out
}

unsafe fn header(w: i32, h: i32) -> BITMAPINFO {
    let mut bi: BITMAPINFO = zeroed();
    bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = -h;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    bi.bmiHeader.biCompression = BI_RGB;
    bi
}

unsafe fn read_bits(bmp: HBITMAP) -> Option<(Vec<u8>, i32, i32)> {
    if bmp.is_null() {
        return None;
    }
    let mut info: BITMAP = zeroed();
    if GetObjectW(bmp, size_of::<BITMAP>() as i32, &mut info as *mut BITMAP as *mut _) == 0 {
        return None;
    }
    let (w, h) = (info.bmWidth, info.bmHeight.abs());
    if !(1..=1024).contains(&w) || !(1..=1024).contains(&h) {
        return None;
    }
    let mut px = vec![0u8; (w * h * 4) as usize];
    let mut bi = header(w, h);
    let dc = GetDC(null_mut());
    if dc.is_null() {
        return None;
    }
    let lines = GetDIBits(dc, bmp, 0, h as u32, px.as_mut_ptr() as *mut _, &mut bi, DIB_RGB_COLORS);
    ReleaseDC(null_mut(), dc);
    (lines == h).then_some((px, w, h))
}

unsafe fn make_icon(px: &[u8], size: i32) -> HICON {
    let bi = header(size, size);
    let mut bits = null_mut();
    let color = CreateDIBSection(null_mut(), &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    if color.is_null() {
        return null_mut();
    }
    if bits.is_null() {
        DeleteObject(color);
        return null_mut();
    }
    std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u8, px.len());
    let zeros = vec![0u8; ((size as usize + 15) / 16) * 2 * size as usize];
    let mask = CreateBitmap(size, size, 1, 1, zeros.as_ptr() as *const _);
    if mask.is_null() {
        DeleteObject(color);
        return null_mut();
    }
    let ii = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
    let ic = CreateIconIndirect(&ii);
    DeleteObject(mask);
    DeleteObject(color);
    ic
}

unsafe fn scaled_icon(px: &[u8], w: i32, h: i32, size: i32) -> HICON {
    let mut out = resample(px, w as usize, h as usize, size as usize, size as usize);
    unpremultiply(&mut out);
    make_icon(&out, size)
}

pub(crate) unsafe fn from_bitmap(bmp: HBITMAP, size: i32) -> HICON {
    let Some((mut px, w, h)) = read_bits(bmp) else { return null_mut() };
    premultiply(&mut px, false, None);
    scaled_icon(&px, w, h, size)
}

unsafe fn shrunk(ic: HICON, size: i32) -> HICON {
    let mut ii: ICONINFO = zeroed();
    if GetIconInfo(ic, &mut ii) == 0 {
        return null_mut();
    }
    let mut info: BITMAP = zeroed();
    let readable = !ii.hbmColor.is_null()
        && GetObjectW(ii.hbmColor, size_of::<BITMAP>() as i32, &mut info as *mut BITMAP as *mut _) != 0;
    let (w, h) = (info.bmWidth, info.bmHeight.abs());
    let out = if readable && w > size && h > size {
        match read_bits(ii.hbmColor) {
            Some((mut px, w, h)) => {
                let mask = read_bits(ii.hbmMask).map(|m| m.0);
                premultiply(&mut px, true, mask.as_deref());
                scaled_icon(&px, w, h, size)
            }
            _ => null_mut(),
        }
    } else {
        null_mut()
    };
    DeleteObject(ii.hbmColor);
    DeleteObject(ii.hbmMask);
    out
}

pub(crate) unsafe fn draw(dc: HDC, x: i32, y: i32, ic: HICON, size: i32) {
    if ic.is_null() || size <= 0 {
        return;
    }
    super::d2d::flush();
    let small = shrunk(ic, size);
    DrawIconEx(dc, x, y, if small.is_null() { ic } else { small }, size, size, 0, null_mut(), DI_NORMAL);
    if !small.is_null() {
        DestroyIcon(small);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_is_at_least_twice_the_target() {
        assert_eq!([14, 24, 25, 32, 40, 48, 64, 200].map(source_px), [48, 48, 64, 64, 96, 96, 128, 256]);
    }

    #[test]
    fn same_size_is_unchanged_and_halving_averages() {
        let src: Vec<u8> = (0..64).collect();
        assert_eq!(resample(&src, 4, 4, 4, 4), src);
        let mut quad = vec![0u8; 16];
        quad[..4].fill(255);
        assert_eq!(resample(&quad, 2, 2, 1, 1), [64; 4]);
    }

    #[test]
    fn uneven_ratios_keep_a_flat_colour_flat() {
        let flat = [10u8, 20, 30, 200].repeat(48 * 48);
        for d in [10usize, 14, 21, 32, 47] {
            assert!(resample(&flat, 48, 48, d, d).chunks_exact(4).all(|p| p == [10, 20, 30, 200]), "{d}");
        }
    }

    #[test]
    fn alpha_forms_are_told_apart() {
        let mut straight = vec![200, 100, 50, 128];
        premultiply(&mut straight, false, None);
        assert_eq!(straight, [100, 50, 25, 128]);
        let mut done = straight.clone();
        premultiply(&mut done, false, None);
        assert_eq!(done, straight);
        unpremultiply(&mut done);
        assert!(done.iter().zip([200u8, 100, 50, 128]).all(|(a, b)| a.abs_diff(b) <= 1));
    }

    #[test]
    fn icons_without_alpha_follow_their_mask() {
        let mut px = vec![9, 9, 9, 0, 7, 7, 7, 0];
        let mask = [0, 0, 0, 0, 255, 255, 255, 0];
        premultiply(&mut px, true, Some(&mask));
        assert_eq!(px, [9, 9, 9, 255, 0, 0, 0, 0]);
    }
}
