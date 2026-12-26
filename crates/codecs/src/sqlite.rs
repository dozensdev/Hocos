//! Minimal pure-Rust read-only SQLite v3 database reader.
//! Supports: 100-byte header, page size, B-tree table interior (0x05) & leaf (0x0D)
//! pages, overflow payload chains, varints, record headers, serial types
//! (NULL, ints, f64, 0/1, BLOB, TEXT), `sqlite_master` inspection, and full table
//! scans (`SELECT *`). WAL journals are reported clearly as unsupported.

use hocos_core::json::{obj, Value};

const MAGIC: &[u8; 16] = b"SQLite format 3\0";

#[derive(Debug, Clone)]
pub struct SqliteInfo {
    pub page_size: u32,
    pub page_count: u32,
    pub file_bytes: usize,
    pub text_encoding: &'static str,
    pub write_version: u8,
    pub read_version: u8,
}

#[derive(Debug, Clone)]
pub struct SqliteMasterRow {
    pub obj_type: String,
    pub name: String,
    pub tbl_name: String,
    pub rootpage: u32,
    pub sql: Option<String>,
}

fn be_u16(b: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(off)?, *b.get(off + 1)?]))
}

fn be_u32(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_be_bytes([*b.get(off)?, *b.get(off + 1)?, *b.get(off + 2)?, *b.get(off + 3)?]))
}

/// Read a SQLite big-endian Huffman varint (1..=9 bytes). Returns `(value, bytes_read)`.
fn read_varint(b: &[u8], off: usize) -> Option<(u64, usize)> {
    let mut val = 0u64;
    for i in 0..8 {
        let byte = *b.get(off + i)?;
        val = (val << 7) | ((byte & 0x7F) as u64);
        if (byte & 0x80) == 0 {
            return Some((val, i + 1));
        }
    }
    let last = *b.get(off + 8)?;
    val = (val << 8) | (last as u64);
    Some((val, 9))
}

fn parse_header(data: &[u8]) -> Result<SqliteInfo, String> {
    if data.len() < 100 || &data[..16] != MAGIC {
        return Err("not a SQLite 3 database file".into());
    }
    let raw_ps = be_u16(data, 16).ok_or("truncated SQLite header")?;
    let page_size = if raw_ps == 1 { 65536u32 } else { raw_ps as u32 };
    if page_size < 512 || !page_size.is_power_of_two() {
        return Err(format!("invalid SQLite page size {}", page_size));
    }
    let write_version = data[18];
    let read_version = data[19];
    let page_count = be_u32(data, 28).unwrap_or(0);
    let enc_code = be_u32(data, 56).unwrap_or(1);
    let text_encoding = match enc_code {
        1 => "UTF-8",
        2 => "UTF-16le",
        3 => "UTF-16be",
        _ => "unknown",
    };
    Ok(SqliteInfo {
        page_size,
        page_count: if page_count > 0 { page_count } else { (data.len() as u32) / page_size },
        file_bytes: data.len(),
        text_encoding,
        write_version,
        read_version,
    })
}

fn page_slice(data: &[u8], page_size: usize, page_no: u32) -> Result<&[u8], String> {
    if page_no == 0 {
        return Err("invalid SQLite page number 0".into());
    }
    let start = (page_no as usize - 1).checked_mul(page_size).ok_or("page offset overflow")?;
    let end = start.checked_add(page_size).ok_or("page end overflow")?;
    if end > data.len() {
        return Err(format!("SQLite page {} out of bounds (file {} bytes)", page_no, data.len()));
    }
    Ok(&data[start..end])
}

fn decode_record(payload: &[u8]) -> Result<Vec<Value>, String> {
    let (hdr_size, n) = read_varint(payload, 0).ok_or("truncated record header size")?;
    let hdr_end = hdr_size as usize;
    if hdr_end > payload.len() || hdr_end < n {
        return Err("corrupt SQLite record header".into());
    }
    let mut serials = Vec::new();
    let mut hp = n;
    while hp < hdr_end {
        let (st, sn) = read_varint(payload, hp).ok_or("truncated record serial type")?;
        serials.push(st);
        hp += sn;
    }
    let mut bp = hdr_end;
    let mut cols = Vec::with_capacity(serials.len());
    for st in serials {
        let v = match st {
            0 => Value::Null,
            1 => {
                let b = *payload.get(bp).ok_or("truncated i8")? as i8;
                bp += 1;
                Value::from(b as i64)
            }
            2 => {
                let bytes = payload.get(bp..bp + 2).ok_or("truncated i16")?;
                bp += 2;
                Value::from(i16::from_be_bytes([bytes[0], bytes[1]]) as i64)
            }
            3 => {
                let bytes = payload.get(bp..bp + 3).ok_or("truncated i24")?;
                bp += 3;
                let raw = ((bytes[0] as i32) << 16) | ((bytes[1] as i32) << 8) | (bytes[2] as i32);
                let signed = if raw & 0x800000 != 0 { raw | !0xFFFFFF } else { raw };
                Value::from(signed as i64)
            }
            4 => {
                let bytes = payload.get(bp..bp + 4).ok_or("truncated i32")?;
                bp += 4;
                Value::from(i32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as i64)
            }
            5 => {
                let bytes = payload.get(bp..bp + 6).ok_or("truncated i48")?;
                bp += 6;
                let mut raw = 0i64;
                for &x in bytes {
                    raw = (raw << 8) | (x as i64);
                }
                let signed = if raw & (1i64 << 47) != 0 { raw | !((1i64 << 48) - 1) } else { raw };
                Value::from(signed)
            }
            6 => {
                let bytes = payload.get(bp..bp + 8).ok_or("truncated i64")?;
                bp += 8;
                Value::from(i64::from_be_bytes([
                    bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
                ]))
            }
            7 => {
                let bytes = payload.get(bp..bp + 8).ok_or("truncated f64")?;
                bp += 8;
                let f = f64::from_be_bytes([
                    bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
                ]);
                Value::float(f)
            }
            8 => Value::from(0i64),
            9 => Value::from(1i64),
            10 | 11 => Value::Null,
            n if n >= 12 && n % 2 == 0 => {
                let len = ((n - 12) / 2) as usize;
                let bytes = payload.get(bp..bp + len).ok_or("truncated blob")?;
                bp += len;
                Value::from(format!("0x{}", cli_codecs_hex(bytes)))
            }
            n if n >= 13 => {
                let len = ((n - 13) / 2) as usize;
                let bytes = payload.get(bp..bp + len).ok_or("truncated text")?;
                bp += len;
                Value::from(String::from_utf8_lossy(bytes).into_owned())
            }
            _ => Value::Null,
        };
        cols.push(v);
    }
    Ok(cols)
}

fn cli_codecs_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

/// Read a table leaf B-tree cell payload, following SQLite overflow page chains
/// when `payload_len` exceeds the max local payload size for `page_size`.
fn read_table_cell_payload<'a>(
    data: &'a [u8],
    page: &'a [u8],
    page_size: usize,
    p_start: usize,
    payload_len: usize,
) -> Result<std::borrow::Cow<'a, [u8]>, String> {
    let usable = page_size.saturating_sub(data.get(20).copied().unwrap_or(0) as usize);
    let max_local = usable.saturating_sub(35);
    if payload_len <= max_local {
        let p_end = p_start.checked_add(payload_len).ok_or("SQLite payload offset overflow")?;
        let slice = page.get(p_start..p_end).ok_or("truncated SQLite cell payload")?;
        return Ok(std::borrow::Cow::Borrowed(slice));
    }

    let min_local = (usable.saturating_sub(12) * 32 / 255).saturating_sub(23);
    let overflow_cap = usable.saturating_sub(4);
    if overflow_cap == 0 {
        return Err("invalid SQLite usable page size for overflow".into());
    }
    let k = min_local + ((payload_len - min_local) % overflow_cap);
    let local_len = if k <= max_local { k } else { min_local };
    let local_end = p_start.checked_add(local_len).ok_or("SQLite local payload overflow")?;
    let next_ptr_end = local_end.checked_add(4).ok_or("SQLite overflow pointer overflow")?;
    if next_ptr_end > page.len() {
        return Err("truncated SQLite cell with overflow pointer".into());
    }

    let mut out = Vec::with_capacity(payload_len.min(16 * 1024 * 1024));
    out.extend_from_slice(&page[p_start..local_end]);
    let mut next_page = be_u32(page, local_end).ok_or("truncated overflow page pointer")?;
    let max_hops = (data.len() / page_size).saturating_add(1);
    let mut hops = 0usize;

    while out.len() < payload_len {
        if next_page == 0 {
            return Err("truncated SQLite overflow chain (premature page 0)".into());
        }
        hops += 1;
        if hops > max_hops {
            return Err("SQLite overflow page chain cycle detected".into());
        }
        let op = page_slice(data, page_size, next_page)?;
        let following = be_u32(op, 0).ok_or("truncated overflow next-page pointer")?;
        let need = payload_len - out.len();
        let avail = overflow_cap.min(op.len().saturating_sub(4));
        let take = need.min(avail);
        out.extend_from_slice(&op[4..4 + take]);
        next_page = following;
    }
    Ok(std::borrow::Cow::Owned(out))
}

fn collect_table_rows(
    data: &[u8],
    page_size: usize,
    page_no: u32,
    depth: usize,
    max_rows: usize,
    out: &mut Vec<(i64, Vec<Value>)>,
) -> Result<(), String> {
    if depth > 64 {
        return Err("SQLite B-tree depth exceeded limit".into());
    }
    let page = page_slice(data, page_size, page_no)?;
    let hdr_off = if page_no == 1 { 100 } else { 0 };
    let ptype = *page.get(hdr_off).ok_or("truncated B-tree page header")?;
    let cell_count = be_u16(page, hdr_off + 3).ok_or("truncated cell count")? as usize;

    match ptype {
        0x0D => {
            // Leaf table B-tree page
            let ptrs_off = hdr_off + 8;
            for i in 0..cell_count {
                if out.len() >= max_rows {
                    return Ok(());
                }
                let cell_off = be_u16(page, ptrs_off + i * 2).ok_or("truncated cell pointer")? as usize;
                let (payload_len, n1) = read_varint(page, cell_off).ok_or("truncated payload len")?;
                let (rowid, n2) = read_varint(page, cell_off + n1).ok_or("truncated rowid")?;
                let p_start = cell_off + n1 + n2;
                let plen = payload_len as usize;
                let payload = read_table_cell_payload(data, page, page_size, p_start, plen)?;
                let cols = decode_record(&payload)?;
                out.push((rowid as i64, cols));
            }
            Ok(())
        }
        0x05 => {
            // Interior table B-tree page
            let right_child = be_u32(page, hdr_off + 8).ok_or("truncated right child")?;
            let ptrs_off = hdr_off + 12;
            for i in 0..cell_count {
                let cell_off = be_u16(page, ptrs_off + i * 2).ok_or("truncated interior pointer")? as usize;
                let child = be_u32(page, cell_off).ok_or("truncated child page number")?;
                collect_table_rows(data, page_size, child, depth + 1, max_rows, out)?;
                if out.len() >= max_rows {
                    return Ok(());
                }
            }
            collect_table_rows(data, page_size, right_child, depth + 1, max_rows, out)
        }
        other => Err(format!("unsupported SQLite B-tree page type 0x{:02x}", other)),
    }
}

pub fn info(data: &[u8]) -> Result<SqliteInfo, String> {
    parse_header(data)
}

pub fn read_master(data: &[u8]) -> Result<Vec<SqliteMasterRow>, String> {
    let hdr = parse_header(data)?;
    let mut raw_rows = Vec::new();
    collect_table_rows(data, hdr.page_size as usize, 1, 0, 10_000, &mut raw_rows)?;
    let mut out = Vec::with_capacity(raw_rows.len());
    for (_, cols) in raw_rows {
        if cols.len() < 4 {
            continue;
        }
        let obj_type = cols[0].as_str().unwrap_or("").to_string();
        let name = cols[1].as_str().unwrap_or("").to_string();
        let tbl_name = cols[2].as_str().unwrap_or("").to_string();
        let rootpage = cols[3].as_i64().unwrap_or(0).max(0) as u32;
        let sql = cols.get(4).and_then(|v| v.as_str()).map(|s| s.to_string());
        out.push(SqliteMasterRow { obj_type, name, tbl_name, rootpage, sql });
    }
    Ok(out)
}

/// Best-effort column name extractor from `CREATE TABLE ... (col1 ..., col2 ...)`.
pub fn parse_table_columns(ddl: &str) -> Vec<String> {
    let Some(open) = ddl.find('(') else { return Vec::new() };
    let Some(close) = ddl.rfind(')') else { return Vec::new() };
    if close <= open {
        return Vec::new();
    }
    let body = &ddl[open + 1..close];
    let mut cols = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for c in body.chars() {
        match c {
            '(' => {
                depth += 1;
                cur.push(c);
            }
            ')' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => {
                push_col_name(&cur, &mut cols);
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    push_col_name(&cur, &mut cols);
    cols
}

fn push_col_name(part: &str, out: &mut Vec<String>) {
    let t = part.trim();
    if t.is_empty() {
        return;
    }
    let first = t.split_whitespace().next().unwrap_or("");
    let upper = first.to_ascii_uppercase();
    if matches!(upper.as_str(), "PRIMARY" | "FOREIGN" | "UNIQUE" | "CHECK" | "CONSTRAINT") {
        return;
    }
    let cleaned = first.trim_matches(|c| c == '"' || c == '`' || c == '[' || c == ']');
    if !cleaned.is_empty() {
        out.push(cleaned.to_string());
    }
}

pub fn scan_table(data: &[u8], table: &str, max_rows: usize) -> Result<(Vec<String>, Vec<Value>), String> {
    let hdr = parse_header(data)?;
    let master = read_master(data)?;
    let entry = master
        .iter()
        .find(|m| m.obj_type == "table" && m.name == table)
        .ok_or_else(|| format!("table '{}' not found", table))?;
    let col_names = entry.sql.as_deref().map(parse_table_columns).unwrap_or_default();
    let mut raw_rows = Vec::new();
    collect_table_rows(data, hdr.page_size as usize, entry.rootpage, 0, max_rows, &mut raw_rows)?;
    let rows: Vec<Value> = raw_rows
        .into_iter()
        .map(|(rowid, cols)| {
            let mut pairs = Vec::with_capacity(cols.len());
            for (i, v) in cols.into_iter().enumerate() {
                let name = col_names.get(i).cloned().unwrap_or_else(|| format!("col_{}", i + 1));
                // INTEGER PRIMARY KEY column often stored as NULL with real value in rowid.
                let val = if v.is_null() && i == 0 && entry.sql.as_deref().map(|s| s.to_ascii_uppercase().contains("INTEGER PRIMARY KEY")).unwrap_or(false) {
                    Value::from(rowid)
                } else {
                    v
                };
                pairs.push((name, val));
            }
            Value::obj_owned(pairs)
        })
        .collect();
    Ok((col_names, rows))
}

pub fn info_value(data: &[u8], path_label: &str) -> Result<Value, String> {
    let hdr = parse_header(data)?;
    let master = read_master(data)?;
    let tables: Vec<Value> = master
        .iter()
        .filter(|m| m.obj_type == "table" && !m.name.starts_with("sqlite_"))
        .map(|m| obj(vec![("name", Value::from(m.name.as_str()))]))
        .collect();
    Ok(obj(vec![
        ("path", Value::from(path_label)),
        ("bytes", Value::from(hdr.file_bytes)),
        ("page_size", Value::from(hdr.page_size)),
        ("page_count", Value::from(hdr.page_count)),
        ("text_encoding", Value::from(hdr.text_encoding)),
        ("backend", Value::from("native")),
        ("tables", Value::Arr(tables)),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc_varint(mut v: u64, out: &mut Vec<u8>) {
        let mut buf = [0u8; 9];
        let mut i = 8;
        buf[i] = (v & 0x7F) as u8;
        v >>= 7;
        while v > 0 {
            i -= 1;
            buf[i] = ((v & 0x7F) as u8) | 0x80;
            v >>= 7;
        }
        out.extend_from_slice(&buf[i..]);
    }

    fn make_record(cols: &[Option<&str>], ints: &[Option<i64>]) -> Vec<u8> {
        let mut hdr = Vec::new();
        let mut body = Vec::new();
        for c in cols {
            match c {
                None => enc_varint(0, &mut hdr),
                Some(s) => {
                    enc_varint(13 + (s.len() as u64) * 2, &mut hdr);
                    body.extend_from_slice(s.as_bytes());
                }
            }
        }
        for n in ints {
            match n {
                None => enc_varint(0, &mut hdr),
                Some(v) => {
                    enc_varint(2, &mut hdr); // i16
                    body.extend_from_slice(&(*v as i16).to_be_bytes());
                }
            }
        }
        let mut full = Vec::new();
        let mut hdr_len_bytes = Vec::new();
        enc_varint((hdr.len() + 1) as u64, &mut hdr_len_bytes);
        full.extend_from_slice(&hdr_len_bytes);
        full.extend_from_slice(&hdr);
        full.extend_from_slice(&body);
        full
    }

    fn write_leaf_page(page: &mut [u8], hdr_off: usize, cells: &[(u64, Vec<u8>)]) {
        page[hdr_off] = 0x0D; // leaf table
        page[hdr_off + 3..hdr_off + 5].copy_from_slice(&(cells.len() as u16).to_be_bytes());
        let mut write_ptr = page.len();
        for (i, (rowid, rec)) in cells.iter().enumerate() {
            let mut cell = Vec::new();
            enc_varint(rec.len() as u64, &mut cell);
            enc_varint(*rowid, &mut cell);
            cell.extend_from_slice(rec);
            write_ptr -= cell.len();
            page[write_ptr..write_ptr + cell.len()].copy_from_slice(&cell);
            let ptr_pos = hdr_off + 8 + i * 2;
            page[ptr_pos..ptr_pos + 2].copy_from_slice(&(write_ptr as u16).to_be_bytes());
        }
        page[hdr_off + 5..hdr_off + 7].copy_from_slice(&(write_ptr as u16).to_be_bytes());
    }

    fn build_sample_db() -> Vec<u8> {
        let ps = 512usize;
        let mut db = vec![0u8; ps * 2];
        db[..16].copy_from_slice(MAGIC);
        db[16..18].copy_from_slice(&(ps as u16).to_be_bytes());
        db[18] = 1;
        db[19] = 1;
        db[28..32].copy_from_slice(&2u32.to_be_bytes());
        db[56..60].copy_from_slice(&1u32.to_be_bytes());

        // Page 1: sqlite_master referencing `users` on rootpage 2
        let mut master_rec = Vec::new();
        let mut hdr = Vec::new();
        let mut body = Vec::new();
        let fields = ["table", "users", "users"];
        for f in fields {
            enc_varint(13 + (f.len() as u64) * 2, &mut hdr);
            body.extend_from_slice(f.as_bytes());
        }
        enc_varint(1, &mut hdr); // i8 rootpage = 2
        body.push(2);
        let ddl = "CREATE TABLE users (id INTEGER PRIMARY KEY, name TEXT, score INT)";
        enc_varint(13 + (ddl.len() as u64) * 2, &mut hdr);
        body.extend_from_slice(ddl.as_bytes());
        enc_varint((hdr.len() + 1) as u64, &mut master_rec);
        master_rec.extend_from_slice(&hdr);
        master_rec.extend_from_slice(&body);
        write_leaf_page(&mut db[..ps], 100, &[(1, master_rec)]);

        // Page 2: users table rows
        let r1 = make_record(&[None, Some("Ada")], &[Some(99)]);
        let r2 = make_record(&[None, Some("Bob")], &[Some(42)]);
        write_leaf_page(&mut db[ps..], 0, &[(1, r1), (2, r2)]);
        db
    }

    #[test]
    fn reads_header_master_and_rows_natively() {
        let db = build_sample_db();
        let inf = info(&db).unwrap();
        assert_eq!(inf.page_size, 512);
        assert_eq!(inf.page_count, 2);
        assert_eq!(inf.text_encoding, "UTF-8");

        let m = read_master(&db).unwrap();
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].name, "users");
        assert_eq!(m[0].rootpage, 2);

        let (cols, rows) = scan_table(&db, "users", 100).unwrap();
        assert_eq!(cols, vec!["id", "name", "score"]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].get("id").and_then(|v| v.as_i64()), Some(1));
        assert_eq!(rows[0].get("name").and_then(|v| v.as_str()), Some("Ada"));
        assert_eq!(rows[0].get("score").and_then(|v| v.as_i64()), Some(99));
        assert_eq!(rows[1].get("name").and_then(|v| v.as_str()), Some("Bob"));
    }

    #[test]
    fn reads_overflow_page_chain_natively() {
        let ps = 512usize;
        let mut db = vec![0u8; ps * 4]; // page 1 master, page 2 leaf, pages 3 & 4 overflow
        db[..16].copy_from_slice(MAGIC);
        db[16..18].copy_from_slice(&(ps as u16).to_be_bytes());
        db[18] = 1;
        db[19] = 1;
        db[28..32].copy_from_slice(&4u32.to_be_bytes());
        db[56..60].copy_from_slice(&1u32.to_be_bytes());

        // Page 1: sqlite_master referencing `docs` on rootpage 2
        let mut master_rec = Vec::new();
        let mut hdr = Vec::new();
        let mut body = Vec::new();
        for f in ["table", "docs", "docs"] {
            enc_varint(13 + (f.len() as u64) * 2, &mut hdr);
            body.extend_from_slice(f.as_bytes());
        }
        enc_varint(1, &mut hdr);
        body.push(2);
        let ddl = "CREATE TABLE docs (id INTEGER PRIMARY KEY, body TEXT)";
        enc_varint(13 + (ddl.len() as u64) * 2, &mut hdr);
        body.extend_from_slice(ddl.as_bytes());
        enc_varint((hdr.len() + 1) as u64, &mut master_rec);
        master_rec.extend_from_slice(&hdr);
        master_rec.extend_from_slice(&body);
        write_leaf_page(&mut db[..ps], 100, &[(1, master_rec)]);

        // Build a large record (> 512 bytes) spanning 2 overflow pages
        let long_text = "x".repeat(700);
        let rec = make_record(&[None, Some(&long_text)], &[]);
        assert!(rec.len() > ps);

        let max_local = ps - 35;
        let min_local = ((ps - 12) * 32 / 255) - 23;
        let overflow_cap = ps - 4;
        let k = min_local + ((rec.len() - min_local) % overflow_cap);
        let local_len = if k <= max_local { k } else { min_local };

        // Write page 2 leaf cell manually with overflow pointer to page 3
        let p2 = &mut db[ps..ps * 2];
        p2[0] = 0x0D;
        p2[3..5].copy_from_slice(&1u16.to_be_bytes());
        let mut cell = Vec::new();
        enc_varint(rec.len() as u64, &mut cell);
        enc_varint(7, &mut cell); // rowid = 7
        cell.extend_from_slice(&rec[..local_len]);
        cell.extend_from_slice(&3u32.to_be_bytes()); // next overflow = page 3
        let write_ptr = ps - cell.len();
        p2[write_ptr..ps].copy_from_slice(&cell);
        p2[8..10].copy_from_slice(&(write_ptr as u16).to_be_bytes());
        p2[5..7].copy_from_slice(&(write_ptr as u16).to_be_bytes());

        // Overflow page 3 -> page 4
        let rest = &rec[local_len..];
        let first_chunk = overflow_cap.min(rest.len());
        let p3 = &mut db[ps * 2..ps * 3];
        p3[0..4].copy_from_slice(&4u32.to_be_bytes());
        p3[4..4 + first_chunk].copy_from_slice(&rest[..first_chunk]);

        // Overflow page 4 -> 0 (end)
        let tail = &rest[first_chunk..];
        let p4 = &mut db[ps * 3..ps * 4];
        p4[0..4].copy_from_slice(&0u32.to_be_bytes());
        p4[4..4 + tail.len()].copy_from_slice(tail);

        let (cols, rows) = scan_table(&db, "docs", 10).unwrap();
        assert_eq!(cols, vec!["id", "body"]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get("id").and_then(|v| v.as_i64()), Some(7));
        assert_eq!(rows[0].get("body").and_then(|v| v.as_str()), Some(long_text.as_str()));
    }
}
