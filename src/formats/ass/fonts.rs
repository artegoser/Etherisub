pub(in crate::formats) fn unpack_resource(data: &str) -> Vec<u8> {
    let mut word = 0_u16;
    let mut bits = 0;
    let mut output = Vec::new();
    for byte in data.bytes() {
        word = (word << 6) | u16::from(byte - 33);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            output.push((word >> bits) as u8);
            word &= (1 << bits) - 1;
        }
    }
    output
}

pub(in crate::formats) fn pack_resource(data: &[u8]) -> String {
    let mut output = String::new();
    let mut word = 0_u16;
    let mut bits = 0;
    for byte in data {
        word = (word << 8) | u16::from(*byte);
        bits += 8;
        while bits >= 6 {
            bits -= 6;
            output.push(char::from(((word >> bits) as u8 & 63) + 33));
        }
        word &= (1 << bits) - 1;
    }
    if bits > 0 {
        output.push(char::from(((word << (6 - bits)) as u8 & 63) + 33));
    }
    output
}

#[cfg(test)]
mod tests {
    use super::{pack_resource, unpack_resource};

    #[test]
    fn subtitle_resources_preserve_binary_bytes_at_each_length_boundary() {
        let data: Vec<_> = (0..=255).collect();
        for size in [0, 1, 2, 3, 5, 60, 63, 255, 256] {
            assert_eq!(unpack_resource(&pack_resource(&data[..size])), data[..size]);
        }
    }
}
