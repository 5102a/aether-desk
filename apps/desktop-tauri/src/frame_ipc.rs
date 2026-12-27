//! Desktop-only byte transport. Default clients receive the original [width, height, RGBA].
//! Compact clients receive [width, height, FourCC, pixels] with tightly packed rows.
//! Both dimensions are u32 LE. No native pointer is ever sent to the WebView.
use aether_core::media::traits::NativeFrameHandle;

const MAX_PIXELS: usize = 8192 * 4320;

fn header(w: usize, h: usize, compact: bool, nv12: bool) -> Option<Vec<u8>> {
    let pixels = w.checked_mul(h)?;
    if pixels == 0 || w > 8192 || h > 8192 || pixels > MAX_PIXELS {
        return None;
    }
    let payload = if nv12 {
        pixels + pixels / 2
    } else {
        pixels * 4
    };
    let mut out = Vec::new();
    out.try_reserve_exact(12 + payload).ok()?;
    out.extend_from_slice(&(w as u32).to_le_bytes());
    out.extend_from_slice(&(h as u32).to_le_bytes());
    if compact {
        out.extend_from_slice(if nv12 { b"NV12" } else { b"RGBA" });
    }
    Some(out)
}

struct Plane<'a> {
    data: &'a [u8],
    stride: usize,
    row_len: usize,
}

impl<'a> Plane<'a> {
    fn new(data: &'a [u8], stride: u32, row_len: usize, rows: usize) -> Option<Self> {
        let stride = stride as usize;
        let last = rows
            .checked_sub(1)?
            .checked_mul(stride)?
            .checked_add(row_len)?;
        if row_len == 0 || stride < row_len || last > data.len() {
            return None;
        }
        Some(Self {
            data: &data[..last],
            stride,
            row_len,
        })
    }

    fn row(&self, index: usize) -> &[u8] {
        let start = index * self.stride;
        &self.data[start..start + self.row_len]
    }

    fn append<const B: usize>(&self, out: &mut Vec<u8>) {
        if B == 1 && self.row_len == self.stride {
            out.extend_from_slice(self.data);
            return;
        }
        for row in self.data.chunks(self.stride) {
            let samples = &row[..self.row_len];
            if B == 1 {
                out.extend_from_slice(samples);
            } else {
                // P010 samples occupy the high bits of LE u16. Preserve the same
                // eight display bits as the software BT.709 conversion.
                out.extend(samples.as_chunks::<2>().0.iter().map(|sample| sample[1]));
            }
        }
    }
}

fn yuv<const B: usize>(
    w: usize,
    h: usize,
    luma: (&[u8], u32),
    chroma: (&[u8], u32),
    compact: bool,
) -> Option<Vec<u8>> {
    let y = Plane::new(luma.0, luma.1, w.checked_mul(B)?, h)?;
    let uv = Plane::new(
        chroma.0,
        chroma.1,
        w.div_ceil(2).checked_mul(2 * B)?,
        h.div_ceil(2),
    )?;
    let nv12 = compact && w.is_multiple_of(2) && h.is_multiple_of(2);
    let mut out = header(w, h, compact, nv12)?;
    if nv12 {
        y.append::<B>(&mut out);
        uv.append::<B>(&mut out);
    } else {
        for row in 0..h {
            let luma = y.row(row);
            let chroma = uv.row(row / 2);
            for col in 0..w {
                let i = (col & !1) * B + (B - 1);
                let u = chroma[i] as i32 - 128;
                let v = chroma[i + B] as i32 - 128;
                let c = (luma[col * B + (B - 1)] as i32 - 16).max(0) * 298;
                let rgb = |value: i32| ((c + value + 128) >> 8).clamp(0, 255) as u8;
                out.extend_from_slice(&[rgb(459 * v), rgb(-55 * u - 136 * v), rgb(541 * u), 255]);
            }
        }
    }
    Some(out)
}

pub fn encode(handle: NativeFrameHandle, compact: bool) -> Option<Vec<u8>> {
    match handle {
        NativeFrameHandle::CpuNv12 {
            width,
            height,
            y_stride,
            uv_stride,
            y_plane,
            uv_plane,
        } => yuv::<1>(
            width as usize,
            height as usize,
            (&y_plane, y_stride),
            (&uv_plane, uv_stride),
            compact,
        ),
        NativeFrameHandle::CpuP010 {
            width,
            height,
            y_stride,
            uv_stride,
            y_plane,
            uv_plane,
        } => yuv::<2>(
            width as usize,
            height as usize,
            (&y_plane, y_stride),
            (&uv_plane, uv_stride),
            compact,
        ),
        NativeFrameHandle::CpuBgra {
            width,
            height,
            stride,
            data,
        } => {
            let (w, h) = (width as usize, height as usize);
            let plane = Plane::new(&data, stride, w.checked_mul(4)?, h)?;
            let mut out = header(w, h, compact, false)?;
            for row in 0..h {
                for px in plane.row(row).as_chunks::<4>().0 {
                    out.extend_from_slice(&[px[2], px[1], px[0], 255]);
                }
            }
            Some(out)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nv12_and_p010_remove_padding_and_use_identical_display_levels() {
        let nv = NativeFrameHandle::CpuNv12 {
            width: 2,
            height: 2,
            y_stride: 4,
            uv_stride: 4,
            y_plane: vec![16, 235, 99, 99, 18, 200].into(),
            uv_plane: vec![128, 128].into(),
        };
        let p010 = NativeFrameHandle::CpuP010 {
            width: 2,
            height: 2,
            y_stride: 6,
            uv_stride: 6,
            y_plane: vec![0, 16, 0, 235, 88, 99, 0, 18, 0, 200].into(),
            uv_plane: vec![0, 128, 0, 128].into(),
        };
        for input in [nv, p010] {
            let compact = encode(input.clone(), true).unwrap();
            assert_eq!(&compact[8..12], b"NV12");
            assert_eq!(&compact[12..], &[16, 235, 18, 200, 128, 128]);
            let legacy = encode(input, false).unwrap();
            assert_eq!(legacy.len(), 8 + 2 * 2 * 4);
            assert_eq!(&legacy[8..16], &[0, 0, 0, 255, 255, 255, 255, 255]);
        }
    }

    #[test]
    fn rejects_bad_layouts_before_allocation() {
        for (w, h, ys, uvs, y, uv) in [
            (0, 1, 1, 2, 1, 2),
            (2, 2, 1, 2, 4, 2),
            (2, 2, 2, 1, 4, 2),
            (2, 2, 2, 2, 3, 2),
            (2, 2, 2, 2, 4, 1),
            (3, 1, 3, 3, 3, 3),
            (u32::MAX, u32::MAX, u32::MAX, u32::MAX, 0, 0),
        ] {
            for compact in [true, false] {
                let input = NativeFrameHandle::CpuNv12 {
                    width: w,
                    height: h,
                    y_stride: ys,
                    uv_stride: uvs,
                    y_plane: vec![0; y].into(),
                    uv_plane: vec![0; uv].into(),
                };
                assert!(encode(input, compact).is_none());
            }
        }
        assert!(header(8192, 8192, true, true).is_none());
    }

    #[test]
    fn odd_dimensions_and_bgra_use_rgba() {
        let rgba = yuv::<1>(3, 1, (&[16, 16, 235], 3), (&[128; 4], 4), true).unwrap();
        assert_eq!(&rgba[8..12], b"RGBA");
        assert_eq!(&rgba[20..], &[255; 4]);
        let rgb = NativeFrameHandle::CpuBgra {
            width: 1,
            height: 2,
            stride: 5,
            data: vec![1, 2, 3, 0, 88, 4, 5, 6, 0].into(),
        };
        assert_eq!(
            &encode(rgb, true).unwrap()[12..],
            &[3, 2, 1, 255, 6, 5, 4, 255]
        );
    }
}
