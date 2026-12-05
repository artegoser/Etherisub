use crate::model::formatting::ColorMatrix;

pub(crate) fn convert(
    rgb: [u8; 3],
    declared: Option<ColorMatrix>,
    video: Option<ColorMatrix>,
) -> [u8; 3] {
    let (Some(declared), Some(video)) = (declared, video) else {
        return rgb;
    };
    if declared == video {
        return rgb;
    }
    let (Some((kr, kb, limited)), Some((video_kr, video_kb, video_limited))) =
        (coefficients(declared), coefficients(video))
    else {
        return rgb;
    };
    let [r, g, b] = rgb.map(f64::from).map(|c| c / 255.0);
    let luma = kr * r + (1.0 - kr - kb) * g + kb * b;
    let cb = (b - luma) / (2.0 * (1.0 - kb));
    let cr = (r - luma) / (2.0 * (1.0 - kr));
    let (offset, ys, cs) = range(limited);
    let (video_offset, video_ys, video_cs) = range(video_limited);
    let y = (offset + luma * ys - video_offset) / video_ys;
    let b = y + cb * cs / video_cs * (2.0 * (1.0 - video_kb));
    let r = y + cr * cs / video_cs * (2.0 * (1.0 - video_kr));
    let g = (y - video_kr * r - video_kb * b) / (1.0 - video_kr - video_kb);
    [r, g, b].map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn coefficients(matrix: ColorMatrix) -> Option<(f64, f64, bool)> {
    use ColorMatrix::*;
    let (kr, kb) = match matrix {
        Identity => return None,
        Bt601Limited | Bt601Full => (0.299, 0.114),
        Bt709Limited | Bt709Full => (0.2126, 0.0722),
        Smpte240mLimited | Smpte240mFull => (0.212, 0.087),
        FccLimited | FccFull => (0.3, 0.11),
    };
    Some((
        kr,
        kb,
        matches!(
            matrix,
            Bt601Limited | Bt709Limited | Smpte240mLimited | FccLimited
        ),
    ))
}

fn range(limited: bool) -> (f64, f64, f64) {
    if limited {
        (16.0, 219.0, 224.0)
    } else {
        (0.0, 255.0, 255.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reinterprets_subtitle_rgb_in_the_video_matrix() {
        use ColorMatrix::*;
        let color = [120, 65, 20];
        assert_eq!(
            convert(color, Some(Bt601Limited), Some(Bt601Limited)),
            color
        );
        assert_eq!(convert(color, Some(Identity), Some(Bt709Limited)), color);
        assert_eq!(
            convert(color, Some(Bt601Limited), Some(Bt709Limited)),
            [125, 68, 17]
        );
        assert_eq!(
            convert([64, 64, 64], Some(Bt601Limited), Some(Bt601Full)),
            [71, 71, 71]
        );
    }
}
