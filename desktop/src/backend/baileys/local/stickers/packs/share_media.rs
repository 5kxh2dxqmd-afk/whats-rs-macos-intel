//! Preserve WebP frames and alpha, but leave private source metadata behind.

pub(super) fn image_only(bytes: &[u8]) -> Result<Vec<u8>, String> {
    redact(bytes).ok_or_else(|| "A sticker in this pack is not a readable WebP image".to_owned())
}

fn redact(bytes: &[u8]) -> Option<Vec<u8>> {
    let size = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
    if bytes.get(..4)? != b"RIFF" || bytes.get(8..12)? != b"WEBP" || size.checked_add(8)? != bytes.len() {
        return None;
    }
    let mut source = bytes.get(12..)?;
    let mut output = bytes[..12].to_vec();
    let mut has_image = false;
    while !source.is_empty() {
        let (id, data) = next_chunk(&mut source)?;
        match id {
            b"VP8X" => {
                let mut canvas: [u8; 10] = data.try_into().ok()?;
                // Keep the alpha and animation flags; drop EXIF, XMP and ICC.
                canvas[0] &= 0x12;
                canvas[1..4].fill(0);
                push_chunk(&mut output, id, &canvas);
            }
            b"VP8 " | b"VP8L" => {
                has_image = true;
                push_chunk(&mut output, id, data);
            }
            b"ALPH" | b"ANIM" => push_chunk(&mut output, id, data),
            b"ANMF" => {
                let mut frame = data.get(..16)?.to_vec();
                frame[15] &= 0x03;
                let mut nested = data.get(16..)?;
                let mut has_frame = false;
                while !nested.is_empty() {
                    let (id, data) = next_chunk(&mut nested)?;
                    if matches!(id, b"VP8 " | b"VP8L") {
                        has_frame = true;
                    }
                    if matches!(id, b"ALPH" | b"VP8 " | b"VP8L") {
                        push_chunk(&mut frame, id, data);
                    }
                }
                if !has_frame {
                    return None;
                }
                has_image = true;
                push_chunk(&mut output, id, &frame);
            }
            _ => {}
        }
    }
    if !has_image {
        return None;
    }
    let size = u32::try_from(output.len() - 8).ok()?;
    output[4..8].copy_from_slice(&size.to_le_bytes());
    Some(output)
}

fn next_chunk<'a>(source: &mut &'a [u8]) -> Option<(&'a [u8; 4], &'a [u8])> {
    let id = source.get(..4)?.try_into().ok()?;
    let len = u32::from_le_bytes(source.get(4..8)?.try_into().ok()?) as usize;
    let end = 8usize.checked_add(len)?;
    let data = source.get(8..end)?;
    *source = source.get(end.checked_add(len % 2)?..)?;
    Some((id, data))
}

fn push_chunk(output: &mut Vec<u8>, id: &[u8; 4], data: &[u8]) {
    output.extend_from_slice(id);
    output.extend_from_slice(&(data.len() as u32).to_le_bytes());
    output.extend_from_slice(data);
    if data.len() % 2 == 1 {
        output.push(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharing_removes_ancillary_metadata_without_reencoding_animation() {
        let mut bytes = b"RIFF\0\0\0\0WEBP".to_vec();
        push_chunk(&mut bytes, b"VP8X", &[0x3e, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        push_chunk(&mut bytes, b"ANIM", &[0; 6]);
        push_chunk(&mut bytes, b"XMP ", b"private-source");
        push_chunk(&mut bytes, b"ICCP", b"private-profile");
        let mut frame = vec![0; 16];
        push_chunk(&mut frame, b"VP8L", b"pixels");
        push_chunk(&mut frame, b"EXIF", b"private-sticker");
        push_chunk(&mut bytes, b"ANMF", &frame);
        let size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&size.to_le_bytes());
        let public = image_only(&bytes).unwrap();
        assert!(!public.windows(7).any(|window| window == b"private"));
        assert_eq!(public[20], 0x12);
        assert!(public.windows(6).any(|window| window == b"pixels"));
        assert!(image_only(&bytes[..bytes.len() - 1]).is_err());
    }
}
