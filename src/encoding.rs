//! ZIP dosya adı kodlamaları: UTF-8, CP437 ve Türkçe CP857.

const CP437_HI: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
const CP857_HI: &str = "ÇüéâäàåçêëèïîıÄÅÉæÆôöòûùİÖÜø£ØŞşáíóúñÑĞğ¿®¬½¼¡«»░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐└┴┬├─┼ãÃ╚╔╩╦╠═╬¤ºªÊËÈ€ÍÎÏ┘┌█▄¦Ì▀ÓßÔÒõÕµ××ÚÛÙìÿ¯´\u{ad}±‗¾¶§÷¸°¨·¹³²■\u{a0}";

fn decode_with(raw: &[u8], table: &[char]) -> String {
    raw.iter()
        .map(|&b| if b < 0x80 { b as char } else { table[(b - 0x80) as usize] })
        .collect()
}

/// Ham ZIP adını çözer. UTF-8 geçerliyse onu, değilse CP857 (Türkçe işaretler varsa) ya da CP437 kullanır.
pub fn decode_name(raw: &[u8]) -> String {
    if raw.is_ascii() {
        return String::from_utf8_lossy(raw).into_owned();
    }
    if let Ok(s) = std::str::from_utf8(raw) {
        return s.to_string();
    }
    let t437: Vec<char> = CP437_HI.chars().collect();
    let t857: Vec<char> = CP857_HI.chars().collect();
    debug_assert_eq!(t437.len(), 128);
    debug_assert_eq!(t857.len(), 128);
    // CP857'ye özgü Türkçe harflerin baytları: ı İ ş Ş ğ Ğ
    let turkish = raw.iter().any(|b| matches!(b, 0x8D | 0x98 | 0x9E | 0x9F | 0xA6 | 0xA7));
    if turkish { decode_with(raw, &t857) } else { decode_with(raw, &t437) }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tables_len() {
        assert_eq!(CP437_HI.chars().count(), 128);
        assert_eq!(CP857_HI.chars().count(), 128);
    }
    #[test]
    fn turkish_857() {
        // "çalışma" CP857: ç=0x87 ı=0x8D ş=0x9F
        let raw = [0x87, b'a', b'l', 0x8D, 0x9F, b'm', b'a'];
        assert_eq!(decode_name(&raw), "çalışma");
        assert_eq!(decode_name("güzel".as_bytes()), "güzel");
    }
}
