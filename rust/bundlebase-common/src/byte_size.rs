//! Human-readable byte sizes, such as `512M`, `4GB` or `1048576`.

/// Parse a byte size: a whole number of bytes, or a whole number followed by
/// a unit. Units are `K`/`KB`, `M`/`MB`, `G`/`GB` and `T`/`TB`, in any letter
/// case, with powers of 1024. Space between the number and the unit is
/// allowed. Returns a message that names the problem when the text is not a
/// size or the size does not fit in `usize`.
pub fn parse_byte_size(text: &str) -> Result<usize, String> {
    let trimmed = text.trim();
    let upper = trimmed.to_uppercase();
    let units: [(&str, u32); 8] = [
        ("TB", 4),
        ("T", 4),
        ("GB", 3),
        ("G", 3),
        ("MB", 2),
        ("M", 2),
        ("KB", 1),
        ("K", 1),
    ];
    let (number, power) = units
        .iter()
        .find_map(|(unit, power)| upper.strip_suffix(unit).map(|n| (n.trim(), *power)))
        .unwrap_or((upper.as_str(), 0));
    let n = number
        .parse::<usize>()
        .map_err(|_| format!("'{trimmed}' is not a size such as 512M, 4GB or 1048576"))?;
    1_024usize
        .checked_pow(power)
        .and_then(|multiplier| n.checked_mul(multiplier))
        .ok_or_else(|| format!("'{trimmed}' is too large"))
}

#[cfg(test)]
mod tests {
    use super::parse_byte_size;

    #[test]
    fn parses_bytes_and_units() {
        assert_eq!(parse_byte_size("1048576"), Ok(1_048_576));
        assert_eq!(parse_byte_size("15M"), Ok(15 * 1024 * 1024));
        assert_eq!(parse_byte_size("15 mb"), Ok(15 * 1024 * 1024));
        assert_eq!(parse_byte_size("3G"), Ok(3 * 1024 * 1024 * 1024));
        assert_eq!(parse_byte_size("2kb"), Ok(2048));
        assert_eq!(parse_byte_size(" 1T "), Ok(1024usize.pow(4)));
    }

    #[test]
    fn rejects_non_sizes() {
        for bad in ["", "lots", "1.5G", "-1M", "M", "12X"] {
            assert!(parse_byte_size(bad).is_err(), "{bad:?} must be rejected");
        }
        assert!(parse_byte_size("99999999999999999999T").is_err());
    }
}
