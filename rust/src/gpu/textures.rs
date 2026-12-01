//! Word-addressed texture storage shared by resident upload and virtual pages.
use crate::assets::ImageMap;
use std::ops::Range;

pub(super) const WORD_BYTES: u64 = 4;
pub(super) const DECODE_LEN: usize = 256;
pub(super) const LUT_LEN: usize = crate::openpbr::GPU_LUT_LEN + DECODE_LEN;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub(super) enum Format {
    Half = 0,
    Rgba = 1,
    Srgb = 2,
    Gray = 3,
    SrgbGray = 4,
    /// 32-bit float RGBA, for the environment only: an HDRI's sun can exceed
    /// the half-float maximum of 65504. The shader reads it in
    /// `environment_texel`, not `pixel_at`.
    Float = 5,
}

impl Format {
    pub(super) fn for_image(image: &ImageMap) -> Self {
        let Some((bytes, srgb)) = image.compact_texels() else {
            return Self::Half;
        };
        let gray = bytes
            .iter()
            .all(|p| p[0] == p[1] && p[1] == p[2] && p[3] == 255);
        match (gray, srgb) {
            (false, false) => Self::Rgba,
            (false, true) => Self::Srgb,
            (true, false) => Self::Gray,
            (true, true) => Self::SrgbGray,
        }
    }

    pub(super) fn words(self, texels: usize) -> usize {
        match self {
            Self::Float => texels * 4,
            Self::Half => texels * 2,
            Self::Rgba | Self::Srgb => texels,
            Self::Gray | Self::SrgbGray => texels.div_ceil(4),
        }
    }

    /// Range is in words, including the zero-padded tail of grayscale images.
    pub(super) fn pack(self, image: &ImageMap, range: Range<usize>) -> Vec<u32> {
        match self {
            Self::Float => range
                .map(|word| {
                    let value = image.texel(word / 4)[word % 4];
                    let value = if value.is_finite() { value.max(0.) } else { 0. };
                    value.to_bits()
                })
                .collect(),
            Self::Half => range
                .map(|word| {
                    let p = image.texel(word / 2);
                    let c = (word % 2) * 2;
                    u32::from(half_bits(p[c])) | (u32::from(half_bits(p[c + 1])) << 16)
                })
                .collect(),
            Self::Rgba | Self::Srgb => {
                let (bytes, _) = image.compact_texels().expect("compact GPU format");
                bytes[range]
                    .iter()
                    .copied()
                    .map(u32::from_le_bytes)
                    .collect()
            }
            Self::Gray | Self::SrgbGray => {
                let (bytes, _) = image.compact_texels().expect("compact GPU format");
                range
                    .map(|word| {
                        u32::from_le_bytes(std::array::from_fn(|i| {
                            bytes.get(word * 4 + i).map_or(0, |p| p[0])
                        }))
                    })
                    .collect()
            }
        }
    }
}

fn half_bits(value: f32) -> u16 {
    half::f16::from_f32(if value.is_finite() {
        value.clamp(0., 65504.)
    } else {
        0.
    })
    .to_bits()
}

/// Keep the previous RGBA16F decode values, including its rounding. Decode sRGB
/// before interpolation; the small lookup table stays hot across texture reads.
pub(super) fn decode_table() -> impl Iterator<Item = [f32; 4]> {
    (0..DECODE_LEN).map(|i| {
        let unit = i as f32 / 255.;
        let srgb = crate::assets::srgb_to_linear(unit);
        [unit, srgb, 0., 0.].map(|v| half::f16::from_bits(half_bits(v)).to_f32())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn float_storage_keeps_values_beyond_half_range() {
        let image = ImageMap {
            width: 1,
            height: 1,
            pixels: vec![[200_000., 0.5, f32::NAN, -1.]],
            compact: None,
        };
        let packed = Format::Float.pack(&image, 0..Format::Float.words(1));
        let values: Vec<_> = packed.into_iter().map(f32::from_bits).collect();
        assert_eq!(values, [200_000., 0.5, 0., 0.]);
    }

    #[test]
    fn compact_decode_matches_previous_half_storage_for_every_byte() {
        let lut: Vec<_> = decode_table().collect();
        for srgb in [false, true] {
            let image = ImageMap::from_texture(
                image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(256, 1, |x, _| {
                    image::Rgba([x as u8, 17, 91, 128])
                })),
                srgb,
                false,
            );
            let format = Format::for_image(&image);
            assert_eq!(format, if srgb { Format::Srgb } else { Format::Rgba });
            assert_eq!(format.words(256), 256);
            let packed = format.pack(&image, 0..256);
            for (index, word) in packed.iter().enumerate() {
                let bytes = word.to_le_bytes();
                let decoded: [f32; 4] =
                    std::array::from_fn(|c| lut[bytes[c] as usize][usize::from(srgb && c < 3)]);
                assert_eq!(
                    decoded,
                    image
                        .texel(index)
                        .map(|v| half::f16::from_bits(half_bits(v)).to_f32())
                );
            }
        }
    }

    #[test]
    fn grayscale_tail_and_partial_word_uploads_are_padded_without_losing_alpha() {
        let image = ImageMap::from_texture(
            image::DynamicImage::ImageLuma8(image::GrayImage::from_fn(7, 1, |x, _| {
                image::Luma([x as u8])
            })),
            false,
            false,
        );
        let format = Format::for_image(&image);
        assert_eq!(format, Format::Gray);
        assert_eq!(format.words(7), 2);
        assert_eq!(format.pack(&image, 0..2), [0x03020100, 0x00060504]);
        assert_eq!(format.pack(&image, 1..2), [0x00060504]);
        let transparent = ImageMap::from_texture(
            image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
                1,
                1,
                image::Rgba([17, 17, 17, 128]),
            )),
            false,
            false,
        );
        assert_eq!(Format::for_image(&transparent), Format::Rgba);
    }

    #[test]
    fn hdr_retains_two_words_and_partial_half_texels() {
        let image = ImageMap {
            width: 1,
            height: 1,
            compact: None,
            pixels: vec![[0.125, 7., 1024., 0.5]],
        };
        let format = Format::for_image(&image);
        assert_eq!(format, Format::Half);
        assert_eq!(format.words(1), 2);
        let words = format.pack(&image, 0..2);
        let decoded: [f32; 4] = std::array::from_fn(|i| {
            half::f16::from_bits((words[i / 2] >> ((i % 2) * 16)) as u16).to_f32()
        });
        assert_eq!(decoded, image.texel(0));
        assert_eq!(format.pack(&image, 1..2), words[1..]);
    }
}
