//! Terminal QR code rendering shared by the TUI pairing dialog and `hespa pair`.
//!
//! The daemon sends QR modules as rows of `'1'` (dark) / `'0'` (light); this module
//! packs two module rows into one text line with Unicode half blocks. Light modules
//! (and the quiet zone) are drawn with the glyph, dark modules are left blank, so the
//! code scans correctly when drawn light-on-dark (the TUI forces white on black).

/// QR modules for `text` (rows of `'1'` / `'0'`, no quiet zone), for offline demo mode.
pub fn qr_rows(text: &str) -> Vec<String> {
    let Ok(code) = qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::M) else {
        return Vec::new();
    };
    let width = code.width();
    code.to_colors()
        .chunks(width)
        .map(|row| {
            row.iter()
                .map(|c| if *c == qrcode::Color::Dark { '1' } else { '0' })
                .collect()
        })
        .collect()
}

/// Renders QR `rows` as half-block lines with a `quiet` module quiet zone on each side.
pub fn half_block_lines(rows: &[String], quiet: usize) -> Vec<String> {
    if rows.is_empty() {
        return Vec::new();
    }
    let width = rows.iter().map(|r| r.chars().count()).max().unwrap_or(0) + quiet * 2;
    // `true` = light module.
    let light_row = vec![true; width];
    let mut grid: Vec<Vec<bool>> = Vec::with_capacity(rows.len() + quiet * 2);
    for _ in 0..quiet {
        grid.push(light_row.clone());
    }
    for row in rows {
        let mut line = vec![true; quiet];
        line.extend(row.chars().map(|c| c != '1'));
        line.resize(width, true);
        grid.push(line);
    }
    for _ in 0..quiet {
        grid.push(light_row.clone());
    }
    grid.chunks(2)
        .map(|pair| {
            let top = &pair[0];
            let bottom = pair.get(1);
            (0..width)
                .map(|x| {
                    let t = top[x];
                    let b = bottom.is_none_or(|row| row[x]);
                    match (t, b) {
                        (true, true) => '█',
                        (true, false) => '▀',
                        (false, true) => '▄',
                        (false, false) => ' ',
                    }
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_blocks_pack_two_rows_per_line_with_quiet_zone() {
        let rows = vec!["10".to_owned(), "01".to_owned(), "11".to_owned()];
        let lines = half_block_lines(&rows, 1);
        // 3 rows + 2 quiet rows = 5 module rows -> 3 text lines; width 2 + 2.
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|l| l.chars().count() == 4));
        // Line 0: quiet row over row "10" -> light/dark = '▀', light/light = '█'.
        assert_eq!(lines[0], "█▀██");
        // Line 1: "01" over "11".
        assert_eq!(lines[1], "█▀ █");
        // Line 2: quiet row with nothing below (treated as light).
        assert_eq!(lines[2], "████");
    }

    #[test]
    fn qr_rows_encode_urls() {
        let rows = qr_rows("http://127.0.0.1:7420/?pair=ABCDEFGH");
        assert!(rows.len() >= 21);
        assert!(half_block_lines(&rows, 2).len() <= rows.len() / 2 + 3);
        assert!(half_block_lines(&[], 2).is_empty());
    }
}
