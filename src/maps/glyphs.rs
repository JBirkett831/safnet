//! Noto Sans glyph ranges for MapLibre's labels, built into the program
//! (see tools/make-glyphs.sh; licence in data/maps/LICENSE.noto.txt).

include!("glyph_index.rs");

pub const STACKS: [&str; 2] = ["Noto Sans Regular", "Noto Sans Italic"];

/// The PBF for a font stack and range such as `0-255`.
pub fn get(stack: &str, range: &str) -> Option<&'static [u8]> {
    GLYPHS
        .iter()
        .find(|(s, r, _)| *s == stack && *r == range)
        .map(|(_, _, bytes)| *bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyphs_cover_basic_latin() {
        for stack in STACKS {
            assert!(
                get(stack, "0-255").is_some_and(|b| !b.is_empty()),
                "{stack}"
            );
        }
        assert!(get("Noto Sans Regular", "9-9").is_none());
        assert!(get("Comic Sans", "0-255").is_none());
    }
}
