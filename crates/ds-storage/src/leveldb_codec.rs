//! Pure safe Rust LevelDB SSTable (`.ldb`/`.sst`), WAL (`.log`), Snappy block,
//! and varint decoders used by [`crate::leveldb_paths`].

const SSTABLE_MAGIC: [u8; 8] = [0x57, 0xfb, 0x80, 0x8b, 0x24, 0x75, 0x47, 0xdb];
const LOG_BLOCK_SIZE: usize = 32768;
const LOG_HEADER_SIZE: usize = 7;
const MAX_UNCOMPRESSED_BLOCK: usize = 64 * 1024 * 1024;
const MAX_SSTABLE_DECODED_BYTES: usize = 128 * 1024 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct LevelEntry {
    pub(crate) key: Vec<u8>,
    pub(crate) seq: u64,
    pub(crate) is_value: bool,
    pub(crate) value: Vec<u8>,
}

pub(crate) fn read_log_records(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut records = Vec::new();
    let mut offset = 0usize;
    let mut fragment = Vec::new();
    let mut in_fragment = false;

    while offset < bytes.len() {
        let in_block = offset % LOG_BLOCK_SIZE;
        let left = LOG_BLOCK_SIZE - in_block;
        if left < LOG_HEADER_SIZE {
            offset += left;
            continue;
        }
        if offset + LOG_HEADER_SIZE > bytes.len() {
            break;
        }
        let len = u16::from_le_bytes([bytes[offset + 4], bytes[offset + 5]]) as usize;
        let rec_type = bytes[offset + 6];
        let start = match offset.checked_add(LOG_HEADER_SIZE) {
            Some(s) => s,
            None => break,
        };
        let end = match start.checked_add(len) {
            Some(e) => e,
            None => break,
        };
        if end > bytes.len() || in_block + LOG_HEADER_SIZE + len > LOG_BLOCK_SIZE {
            break;
        }
        let payload = &bytes[start..end];
        match rec_type {
            1 => {
                records.push(payload.to_vec());
                in_fragment = false;
                fragment.clear();
            }
            2 => {
                fragment.clear();
                fragment.extend_from_slice(payload);
                in_fragment = true;
            }
            3 if in_fragment => {
                fragment.extend_from_slice(payload);
            }
            4 if in_fragment => {
                fragment.extend_from_slice(payload);
                records.push(std::mem::take(&mut fragment));
                in_fragment = false;
            }
            0 => {
                offset += left;
                continue;
            }
            _ => {
                fragment.clear();
                in_fragment = false;
            }
        }
        offset = end;
    }
    records
}

pub(crate) fn parse_write_batch(batch: &[u8], out: &mut Vec<LevelEntry>) {
    if batch.len() < 12 {
        return;
    }
    let Ok(seq_bytes) = batch[0..8].try_into() else {
        return;
    };
    let Ok(cnt_bytes) = batch[8..12].try_into() else {
        return;
    };
    let base_seq = u64::from_le_bytes(seq_bytes);
    let count = u32::from_le_bytes(cnt_bytes);
    let mut pos = 12usize;

    for idx in 0..count {
        let Some(&tag) = batch.get(pos) else {
            break;
        };
        pos += 1;
        let seq = base_seq.saturating_add(u64::from(idx));
        match tag {
            0 => {
                let Some(key) = read_length_prefixed(batch, &mut pos) else {
                    break;
                };
                out.push(LevelEntry {
                    key: key.to_vec(),
                    seq,
                    is_value: false,
                    value: Vec::new(),
                });
            }
            1 => {
                let Some(key) = read_length_prefixed(batch, &mut pos) else {
                    break;
                };
                let Some(val) = read_length_prefixed(batch, &mut pos) else {
                    break;
                };
                out.push(LevelEntry {
                    key: key.to_vec(),
                    seq,
                    is_value: true,
                    value: val.to_vec(),
                });
            }
            _ => break,
        }
    }
}

pub(crate) fn parse_sstable(bytes: &[u8], out: &mut Vec<LevelEntry>) {
    parse_sstable_with_budget(bytes, out, MAX_SSTABLE_DECODED_BYTES);
}

fn parse_sstable_with_budget(bytes: &[u8], out: &mut Vec<LevelEntry>, max_decoded_bytes: usize) {
    if bytes.len() < 48 || bytes[bytes.len() - 8..] != SSTABLE_MAGIC {
        return;
    }
    let footer = &bytes[bytes.len() - 48..bytes.len() - 8];
    let mut fpos = 0usize;
    if read_varint64(footer, &mut fpos).is_none() || read_varint64(footer, &mut fpos).is_none() {
        return;
    }
    let Some(idx_off) = read_varint64(footer, &mut fpos) else {
        return;
    };
    let Some(idx_size) = read_varint64(footer, &mut fpos) else {
        return;
    };
    let Some(index_block) = read_sstable_block(bytes, idx_off, idx_size) else {
        return;
    };
    let mut total_decoded = 0usize;
    let Some(index_entries) =
        decode_block_entries_bounded(&index_block, max_decoded_bytes, &mut total_decoded)
    else {
        return;
    };

    let mut seen_offsets = std::collections::HashSet::new();
    for (_, handle) in index_entries {
        let mut hpos = 0usize;
        let Some(data_off) = read_varint64(&handle, &mut hpos) else {
            continue;
        };
        let Some(data_size) = read_varint64(&handle, &mut hpos) else {
            continue;
        };
        if !seen_offsets.insert(data_off) {
            continue;
        }
        let Some(data_block) = read_sstable_block(bytes, data_off, data_size) else {
            continue;
        };
        let Some(entries) =
            decode_block_entries_bounded(&data_block, max_decoded_bytes, &mut total_decoded)
        else {
            break;
        };
        for (ikey, value) in entries {
            if ikey.len() < 8 {
                continue;
            }
            let Ok(trailer_bytes) = ikey[ikey.len() - 8..].try_into() else {
                continue;
            };
            let trailer = u64::from_le_bytes(trailer_bytes);
            let val_type = (trailer & 0xff) as u8;
            let seq = trailer >> 8;
            out.push(LevelEntry {
                key: ikey[..ikey.len() - 8].to_vec(),
                seq,
                is_value: val_type == 1,
                value,
            });
        }
    }
}

fn read_sstable_block(bytes: &[u8], offset: u64, size: u64) -> Option<Vec<u8>> {
    let off = usize::try_from(offset).ok()?;
    let sz = usize::try_from(size).ok()?;
    let end = off.checked_add(sz)?;
    let raw = bytes.get(off..end)?;
    let comp_type = *bytes.get(end)?;
    match comp_type {
        0 => Some(raw.to_vec()),
        1 => snappy_decompress(raw),
        _ => None,
    }
}

#[allow(dead_code)]
fn decode_block_entries(block: &[u8]) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut total = 0usize;
    decode_block_entries_bounded(block, MAX_SSTABLE_DECODED_BYTES, &mut total)
}

fn decode_block_entries_bounded(
    block: &[u8],
    max_decoded_bytes: usize,
    total_decoded: &mut usize,
) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
    if block.len() < 4 {
        return None;
    }
    let restarts_count = u32::from_le_bytes(block[block.len() - 4..].try_into().ok()?) as usize;
    let restarts_bytes = restarts_count.checked_mul(4)?.checked_add(4)?;
    let limit = block.len().checked_sub(restarts_bytes)?;
    let entries_buf = &block[..limit];

    let mut out = Vec::new();
    let mut prev_key: Vec<u8> = Vec::new();
    let mut pos = 0usize;
    while pos < entries_buf.len() {
        let shared = read_varint32(entries_buf, &mut pos)? as usize;
        let unshared = read_varint32(entries_buf, &mut pos)? as usize;
        let val_len = read_varint32(entries_buf, &mut pos)? as usize;
        if shared > prev_key.len() {
            return None;
        }
        let key_len = shared.checked_add(unshared)?;
        let entry_bytes = key_len.checked_add(val_len)?;
        let next_total = total_decoded.checked_add(entry_bytes)?;
        if next_total > max_decoded_bytes {
            return None;
        }
        let key_end = pos.checked_add(unshared)?;
        let key_delta = entries_buf.get(pos..key_end)?;
        pos = key_end;
        let val_end = pos.checked_add(val_len)?;
        let value = entries_buf.get(pos..val_end)?;
        pos = val_end;

        let mut key = Vec::with_capacity(key_len);
        key.extend_from_slice(&prev_key[..shared]);
        key.extend_from_slice(key_delta);
        out.push((key.clone(), value.to_vec()));
        prev_key = key;
        *total_decoded = next_total;
    }
    Some(out)
}

fn snappy_decompress(src: &[u8]) -> Option<Vec<u8>> {
    const MAX_INITIAL_CAPACITY: usize = 64 * 1024;
    let mut pos = 0usize;
    let target_len = read_varint32(src, &mut pos)? as usize;
    if target_len > MAX_UNCOMPRESSED_BLOCK {
        return None;
    }
    let init_cap = target_len
        .min(src.len().saturating_mul(8))
        .min(MAX_INITIAL_CAPACITY);
    let mut out = Vec::with_capacity(init_cap);
    while pos < src.len() {
        let tag = src[pos];
        pos += 1;
        match tag & 0x03 {
            0 => {
                let len_field = (tag >> 2) as usize;
                let lit_len = if len_field < 60 {
                    len_field + 1
                } else {
                    let extra = len_field - 59;
                    let mut len = 0usize;
                    for shift in 0..extra {
                        len |= (*src.get(pos)? as usize) << (shift * 8);
                        pos += 1;
                    }
                    len.checked_add(1)?
                };
                if out.len().checked_add(lit_len)? > target_len {
                    return None;
                }
                let end = pos.checked_add(lit_len)?;
                out.extend_from_slice(src.get(pos..end)?);
                pos = end;
            }
            1 => {
                let len = ((tag >> 2) & 0x07) as usize + 4;
                let offset = (((tag >> 5) as usize) << 8) | (*src.get(pos)? as usize);
                pos += 1;
                copy_backref(&mut out, offset, len, target_len)?;
            }
            2 => {
                let len = (tag >> 2) as usize + 1;
                let b0 = *src.get(pos)?;
                let b1 = *src.get(pos.checked_add(1)?)?;
                pos = pos.checked_add(2)?;
                copy_backref(&mut out, u16::from_le_bytes([b0, b1]) as usize, len, target_len)?;
            }
            _ => {
                let len = (tag >> 2) as usize + 1;
                let end = pos.checked_add(4)?;
                let b: [u8; 4] = src.get(pos..end)?.try_into().ok()?;
                pos = end;
                copy_backref(&mut out, u32::from_le_bytes(b) as usize, len, target_len)?;
            }
        }
    }
    (out.len() == target_len).then_some(out)
}

fn copy_backref(out: &mut Vec<u8>, offset: usize, len: usize, target_len: usize) -> Option<()> {
    let new_len = out.len().checked_add(len)?;
    if offset == 0 || offset > out.len() || new_len > target_len || new_len > MAX_UNCOMPRESSED_BLOCK {
        return None;
    }
    for _ in 0..len {
        let b = out[out.len() - offset];
        out.push(b);
    }
    Some(())
}

pub(crate) fn read_varint32(buf: &[u8], pos: &mut usize) -> Option<u32> {
    let v = read_varint64(buf, pos)?;
    u32::try_from(v).ok()
}

pub(crate) fn read_varint64(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut result = 0_u64;
    let mut shift = 0_u32;
    while shift < 64 {
        let byte = *buf.get(*pos)?;
        *pos += 1;
        result |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(result);
        }
        shift += 7;
    }
    None
}

pub(crate) fn read_length_prefixed<'a>(buf: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    let len = read_varint32(buf, pos)? as usize;
    let end = pos.checked_add(len)?;
    let slice = buf.get(*pos..end)?;
    *pos = end;
    Some(slice)
}

#[cfg(test)]
mod tests {
    use super::{decode_block_entries, read_length_prefixed, snappy_decompress};

    #[test]
    fn snappy_decompress_rejects_oversized_and_overflowing_inputs_without_oom() {
        // 5-byte varint claiming 64 MiB must fail cleanly without panicking/OOM
        let bogus_huge = [0x80, 0x80, 0x80, 0x20, 0x00];
        assert!(snappy_decompress(&bogus_huge).is_none());

        // Over MAX_UNCOMPRESSED_BLOCK (64 MiB + 1) rejected immediately
        let over_max = [0x81, 0x80, 0x80, 0x20, 0x00];
        assert!(snappy_decompress(&over_max).is_none());

        // Claims target_len = 1, emits 1 literal byte, then backref exceeds target_len
        let backref_overflow = [0x01, 0x00, b'a', (60 << 2) | 1, 1];
        assert!(snappy_decompress(&backref_overflow).is_none());

        // Literal with 4-byte length = u32::MAX (len_field = 63) must return None cleanly
        let lit_u32_max = [0x05, 63 << 2, 0xff, 0xff, 0xff, 0xff, b'a'];
        assert!(snappy_decompress(&lit_u32_max).is_none());

        let mut pos = 0;
        assert!(read_length_prefixed(&[0xff, 0xff, 0xff, 0xff, 0x0f], &mut pos).is_none());

        // Block entry claiming unshared = u32::MAX must return None cleanly
        let bad_block = [0x00, 0xff, 0xff, 0xff, 0xff, 0x0f, 0x00, 0, 0, 0, 0];
        assert!(decode_block_entries(&bad_block).is_none());
    }

    #[test]
    fn decode_block_and_sstable_block_amplification_bombs() {
        use super::{decode_block_entries_bounded, parse_sstable_with_budget, SSTABLE_MAGIC};

        fn put_varint(buf: &mut Vec<u8>, mut v: u64) {
            while v >= 0x80 {
                buf.push((v as u8 & 0x7f) | 0x80);
                v >>= 7;
            }
            buf.push(v as u8);
        }

        // Prefix-compression bomb: tiny shared=50, unshared=1 entries repeating > budget
        let mut block = Vec::new();
        put_varint(&mut block, 0);
        put_varint(&mut block, 64);
        put_varint(&mut block, 0);
        block.extend_from_slice(&[b'k'; 64]);
        for _ in 0..20 {
            put_varint(&mut block, 63);
            put_varint(&mut block, 1);
            put_varint(&mut block, 0);
            block.push(b'x');
        }
        block.extend_from_slice(&0_u32.to_le_bytes());
        block.extend_from_slice(&1_u32.to_le_bytes());
        let mut total = 0usize;
        assert!(decode_block_entries_bounded(&block, 512, &mut total).is_none());

        // SSTable index pointing twice to the same data block must only emit once
        let mut data_block = Vec::new();
        let mut ikey = b"key1".to_vec();
        ikey.extend_from_slice(&((1_u64 << 8) | 1).to_le_bytes());
        put_varint(&mut data_block, 0);
        put_varint(&mut data_block, ikey.len() as u64);
        put_varint(&mut data_block, 3);
        data_block.extend_from_slice(&ikey);
        data_block.extend_from_slice(b"val");
        data_block.extend_from_slice(&0_u32.to_le_bytes());
        data_block.extend_from_slice(&1_u32.to_le_bytes());

        let mut sst = Vec::new();
        let data_off = sst.len() as u64;
        let data_len = data_block.len() as u64;
        sst.extend_from_slice(&data_block);
        sst.push(0); // uncompressed

        let mut handle = Vec::new();
        put_varint(&mut handle, data_off);
        put_varint(&mut handle, data_len);

        let mut idx_block = Vec::new();
        for k in [b"a", b"b"] {
            put_varint(&mut idx_block, 0);
            put_varint(&mut idx_block, 1);
            put_varint(&mut idx_block, handle.len() as u64);
            idx_block.extend_from_slice(k);
            idx_block.extend_from_slice(&handle);
        }
        idx_block.extend_from_slice(&0_u32.to_le_bytes());
        idx_block.extend_from_slice(&1_u32.to_le_bytes());

        let idx_off = sst.len() as u64;
        let idx_len = idx_block.len() as u64;
        sst.extend_from_slice(&idx_block);
        sst.push(0);

        let mut footer = Vec::new();
        put_varint(&mut footer, 0);
        put_varint(&mut footer, 0);
        put_varint(&mut footer, idx_off);
        put_varint(&mut footer, idx_len);
        footer.resize(40, 0);
        sst.extend_from_slice(&footer);
        sst.extend_from_slice(&SSTABLE_MAGIC);

        let mut entries = Vec::new();
        parse_sstable_with_budget(&sst, &mut entries, 1024 * 1024);
        assert_eq!(entries.len(), 1, "duplicate index handle must not duplicate entries");
    }
}
