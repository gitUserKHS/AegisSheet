//! DEFLATE (RFC 1951) decoder and encoder, and CRC-32, for ZIP containers (.xlsx, .aegis v3).
//!
//! The decoder is table driven and stops at a caller-given output limit (decompression bombs).
//! The encoder uses LZ77 with hash chains and dynamic Huffman blocks (stored blocks for data
//! that does not compress).

// ---- CRC-32 (IEEE, reflected) ------------------------------------------------------------------

const fn crc_table() -> [[u32; 256]; 8] {
    let mut t = [[0u32; 256]; 8];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut i = 0;
    while i < 256 {
        let mut s = 1;
        while s < 8 {
            let prev = t[s - 1][i];
            t[s][i] = (prev >> 8) ^ t[0][(prev & 0xFF) as usize];
            s += 1;
        }
        i += 1;
    }
    t
}
static CRC: [[u32; 256]; 8] = crc_table();

pub fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    let mut chunks = data.chunks_exact(8);
    for ch in &mut chunks {
        let lo = u32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]) ^ c;
        let hi = u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]);
        c = CRC[7][(lo & 0xFF) as usize]
            ^ CRC[6][((lo >> 8) & 0xFF) as usize]
            ^ CRC[5][((lo >> 16) & 0xFF) as usize]
            ^ CRC[4][(lo >> 24) as usize]
            ^ CRC[3][(hi & 0xFF) as usize]
            ^ CRC[2][((hi >> 8) & 0xFF) as usize]
            ^ CRC[1][((hi >> 16) & 0xFF) as usize]
            ^ CRC[0][(hi >> 24) as usize];
    }
    for &b in chunks.remainder() {
        c = CRC[0][((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    !c
}

// ---- shared tables -------------------------------------------------------------------------------

const LBASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEXT: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DBASE: [u16; 30] =
    [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DEXT: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
const CL_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

fn reverse_bits(mut v: u32, n: u32) -> u32 {
    let mut r = 0;
    for _ in 0..n {
        r = (r << 1) | (v & 1);
        v >>= 1;
    }
    r
}

/// Canonical Huffman codes from code lengths.
fn canonical_codes(lens: &[u8]) -> Vec<u32> {
    let mut count = [0u32; 16];
    for &l in lens {
        count[l as usize] += 1;
    }
    count[0] = 0;
    let mut next = [0u32; 16];
    let mut code = 0;
    for b in 1..16 {
        code = (code + count[b - 1]) << 1;
        next[b] = code;
    }
    lens.iter()
        .map(|&l| {
            if l == 0 {
                0
            } else {
                let c = next[l as usize];
                next[l as usize] += 1;
                c
            }
        })
        .collect()
}

// ---- inflate ---------------------------------------------------------------------------------

struct Table {
    /// indexed by the next `bits` input bits: (symbol << 4) | length; 0 = invalid code
    entries: Vec<u32>,
    bits: u32,
}

impl Table {
    fn new(lens: &[u8]) -> Result<Table, String> {
        let max = lens.iter().copied().max().unwrap_or(0) as u32;
        if max == 0 {
            return Ok(Table { entries: vec![0; 2], bits: 1 });
        }
        // over-subscribed codes are corrupt; incomplete ones are allowed (single distance code)
        let mut left: i64 = 1;
        let mut count = [0i64; 16];
        for &l in lens {
            count[l as usize] += 1;
        }
        for c in count.iter().skip(1) {
            left = left * 2 - c;
            if left < 0 {
                return Err("over-subscribed Huffman code".into());
            }
        }
        let codes = canonical_codes(lens);
        let mut entries = vec![0u32; 1 << max];
        for (sym, (&l, &c)) in lens.iter().zip(&codes).enumerate() {
            if l == 0 {
                continue;
            }
            let r = reverse_bits(c, l as u32);
            let step = 1usize << l;
            let mut i = r as usize;
            while i < entries.len() {
                entries[i] = ((sym as u32) << 4) | l as u32;
                i += step;
            }
        }
        Ok(Table { entries, bits: max })
    }
}

struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u64,
    n: u32,
    /// zero bytes fed past the end of the input
    over: u32,
}

impl Bits<'_> {
    #[inline]
    fn refill(&mut self) {
        while self.n <= 56 {
            let b = if self.pos < self.data.len() {
                self.pos += 1;
                self.data[self.pos - 1]
            } else {
                self.over += 1;
                0
            };
            self.buf |= (b as u64) << self.n;
            self.n += 8;
        }
    }

    #[inline]
    fn take(&mut self, k: u32) -> Result<u32, String> {
        if k == 0 {
            return Ok(0);
        }
        if self.n < k {
            self.refill();
        }
        let v = (self.buf & ((1u64 << k) - 1)) as u32;
        self.buf >>= k;
        self.n -= k;
        self.check()?;
        Ok(v)
    }

    fn check(&self) -> Result<(), String> {
        // bits fed from padding beyond the input that were actually consumed
        if self.over as u64 * 8 > self.n as u64 {
            return Err("unexpected end of DEFLATE data".into());
        }
        Ok(())
    }

    #[inline]
    fn decode(&mut self, t: &Table) -> Result<u32, String> {
        if self.n < 15 {
            self.refill();
        }
        let e = t.entries[(self.buf & ((1u64 << t.bits) - 1)) as usize];
        let l = e & 15;
        if l == 0 {
            return Err("invalid Huffman code".into());
        }
        self.buf >>= l;
        self.n -= l;
        self.check()?;
        Ok(e >> 4)
    }

    fn align(&mut self) {
        let drop = self.n % 8;
        self.buf >>= drop;
        self.n -= drop;
    }
}

/// Decompresses raw DEFLATE data, failing once the output would exceed `max_out` bytes.
pub fn inflate(data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    let mut out: Vec<u8> = Vec::with_capacity(data.len().saturating_mul(3).min(max_out).min(64 << 20));
    let mut br = Bits { data, pos: 0, buf: 0, n: 0, over: 0 };
    let fixed_lit: Vec<u8> = (0..288)
        .map(|i| {
            if i < 144 {
                8
            } else if i < 256 {
                9
            } else if i < 280 {
                7
            } else {
                8
            }
        })
        .collect();
    loop {
        let last = br.take(1)?;
        let ty = br.take(2)?;
        match ty {
            0 => {
                br.align();
                let len = br.take(16)? as usize;
                let nlen = br.take(16)? as usize;
                if len != !nlen & 0xFFFF {
                    return Err("stored block length check failed".into());
                }
                if out.len() + len > max_out {
                    return Err("decompressed data exceeds the size limit".into());
                }
                for _ in 0..len {
                    out.push(br.take(8)? as u8);
                }
            }
            1 | 2 => {
                let (lit, dist) = if ty == 1 {
                    (Table::new(&fixed_lit)?, Table::new(&[5u8; 30])?)
                } else {
                    let hlit = br.take(5)? as usize + 257;
                    let hdist = br.take(5)? as usize + 1;
                    let hclen = br.take(4)? as usize + 4;
                    if hlit > 286 || hdist > 30 {
                        return Err("bad dynamic block counts".into());
                    }
                    let mut cl = [0u8; 19];
                    for &i in CL_ORDER.iter().take(hclen) {
                        cl[i] = br.take(3)? as u8;
                    }
                    let clt = Table::new(&cl)?;
                    let mut lens = vec![0u8; hlit + hdist];
                    let mut i = 0;
                    while i < lens.len() {
                        let sym = br.decode(&clt)?;
                        let (val, rep) = match sym {
                            0..=15 => (sym as u8, 1),
                            16 => {
                                if i == 0 {
                                    return Err("repeat with no previous length".into());
                                }
                                (lens[i - 1], 3 + br.take(2)? as usize)
                            }
                            17 => (0, 3 + br.take(3)? as usize),
                            _ => (0, 11 + br.take(7)? as usize),
                        };
                        if i + rep > lens.len() {
                            return Err("code lengths overflow".into());
                        }
                        lens[i..i + rep].fill(val);
                        i += rep;
                    }
                    if lens[256] == 0 {
                        return Err("missing end-of-block code".into());
                    }
                    (Table::new(&lens[..hlit])?, Table::new(&lens[hlit..])?)
                };
                loop {
                    let sym = br.decode(&lit)?;
                    if sym < 256 {
                        if out.len() >= max_out {
                            return Err("decompressed data exceeds the size limit".into());
                        }
                        out.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let li = sym as usize - 257;
                        if li >= 29 {
                            return Err("invalid length code".into());
                        }
                        let len = LBASE[li] as usize + br.take(LEXT[li] as u32)? as usize;
                        let di = br.decode(&dist)? as usize;
                        if di >= 30 {
                            return Err("invalid distance code".into());
                        }
                        let d = DBASE[di] as usize + br.take(DEXT[di] as u32)? as usize;
                        if d > out.len() {
                            return Err("distance before start of output".into());
                        }
                        if out.len() + len > max_out {
                            return Err("decompressed data exceeds the size limit".into());
                        }
                        let start = out.len() - d;
                        if d >= len {
                            out.extend_from_within(start..start + len);
                        } else {
                            for k in 0..len {
                                out.push(out[start + k]);
                            }
                        }
                    }
                }
            }
            _ => return Err("invalid block type".into()),
        }
        if last == 1 {
            return Ok(out);
        }
    }
}

// ---- deflate ---------------------------------------------------------------------------------

struct BitSink {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl BitSink {
    #[inline]
    fn put(&mut self, v: u32, k: u32) {
        self.acc |= (v as u64) << self.n;
        self.n += k;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }

    fn flush(&mut self) {
        if self.n > 0 {
            self.out.push(self.acc as u8);
        }
        self.acc = 0;
        self.n = 0;
    }
}

/// Huffman code lengths for `freq`, at most `limit` bits; at least two symbols get a code.
fn code_lengths(freq: &[u32], limit: u8) -> Vec<u8> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    let mut f: Vec<u64> = freq.iter().map(|&x| x as u64).collect();
    let used = f.iter().filter(|&&x| x > 0).count();
    if used < 2 {
        // a complete code needs two symbols
        for (i, x) in f.iter_mut().enumerate() {
            if *x == 0 && (i < 2) {
                *x = 1;
            }
        }
        if f.iter().filter(|&&x| x > 0).count() < 2 {
            f[0] = f[0].max(1);
            f[1] = f[1].max(1);
        }
    }
    loop {
        let n = f.len();
        // nodes: leaves 0..n, internal after; parent links
        let mut parent: Vec<usize> = vec![usize::MAX; 2 * n];
        let mut heap: BinaryHeap<Reverse<(u64, usize)>> = f.iter().enumerate().filter(|(_, &w)| w > 0).map(|(i, &w)| Reverse((w, i))).collect();
        let mut next = n;
        while heap.len() > 1 {
            let Reverse((w1, a)) = heap.pop().unwrap();
            let Reverse((w2, b)) = heap.pop().unwrap();
            parent[a] = next;
            parent[b] = next;
            heap.push(Reverse((w1 + w2, next)));
            next += 1;
        }
        let mut lens = vec![0u8; n];
        let mut max = 0;
        for (i, l) in lens.iter_mut().enumerate() {
            if f[i] == 0 {
                continue;
            }
            let mut d = 0u32;
            let mut p = i;
            while parent[p] != usize::MAX {
                p = parent[p];
                d += 1;
            }
            *l = d.min(255) as u8;
            max = max.max(d);
        }
        if max <= limit as u32 {
            return lens;
        }
        // flatten the distribution and try again
        for x in f.iter_mut() {
            if *x > 0 {
                *x = (*x >> 1).max(1);
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Sym {
    Lit(u8),
    /// (length 3..258, distance 1..32768)
    Match(u16, u16),
}

fn len_code(len: u16) -> (usize, u32, u32) {
    let i = match LBASE.binary_search(&len) {
        Ok(i) => i,
        Err(i) => i - 1,
    };
    // 258 has its own code (28) without extra bits
    let i = if len == 258 { 28 } else { i.min(27) };
    (257 + i, (len - LBASE[i]) as u32, LEXT[i] as u32)
}

fn dist_code(d: u16) -> (usize, u32, u32) {
    let i = match DBASE.binary_search(&d) {
        Ok(i) => i,
        Err(i) => i - 1,
    };
    (i, (d - DBASE[i]) as u32, DEXT[i] as u32)
}

fn write_block(bs: &mut BitSink, syms: &[Sym], raw: &[u8], last: bool) {
    let mut lf = vec![0u32; 286];
    let mut df = vec![0u32; 30];
    for s in syms {
        match *s {
            Sym::Lit(b) => lf[b as usize] += 1,
            Sym::Match(l, d) => {
                lf[len_code(l).0] += 1;
                df[dist_code(d).0] += 1;
            }
        }
    }
    lf[256] += 1;
    let ll = code_lengths(&lf, 15);
    let dl = code_lengths(&df, 15);
    let hlit = (257..=286).rev().find(|&n| ll[n - 1] != 0).unwrap_or(257).max(257);
    let hdist = (1..=30).rev().find(|&n| dl[n - 1] != 0).unwrap_or(1).max(1);
    // run-length encode the code lengths
    let all: Vec<u8> = ll[..hlit].iter().chain(&dl[..hdist]).copied().collect();
    let mut rle: Vec<(u8, u32, u32)> = Vec::new(); // (symbol, extra value, extra bits)
    let mut i = 0;
    while i < all.len() {
        let v = all[i];
        let mut run = 1;
        while i + run < all.len() && all[i + run] == v {
            run += 1;
        }
        let mut left = run;
        if v == 0 {
            while left >= 11 {
                let k = left.min(138);
                rle.push((18, (k - 11) as u32, 7));
                left -= k;
            }
            if left >= 3 {
                rle.push((17, (left - 3) as u32, 3));
                left = 0;
            }
        } else {
            rle.push((v, 0, 0));
            left -= 1;
            while left >= 3 {
                let k = left.min(6);
                rle.push((16, (k - 3) as u32, 2));
                left -= k;
            }
        }
        for _ in 0..left {
            rle.push((v, 0, 0));
        }
        i += run;
    }
    let mut cf = vec![0u32; 19];
    for r in &rle {
        cf[r.0 as usize] += 1;
    }
    let cl = code_lengths(&cf, 7);
    let hclen = (4..=19).rev().find(|&n| cl[CL_ORDER[n - 1]] != 0).unwrap_or(4);
    // size of the dynamic block in bits versus a stored block
    let mut bits: u64 = 3 + 5 + 5 + 4 + 3 * hclen as u64;
    for r in &rle {
        bits += cl[r.0 as usize] as u64 + r.2 as u64;
    }
    for (s, f) in lf.iter().enumerate() {
        bits += *f as u64 * ll[s] as u64;
        if s >= 257 && *f > 0 {
            bits += *f as u64 * LEXT[s - 257] as u64;
        }
    }
    for (s, f) in df.iter().enumerate() {
        bits += *f as u64 * (dl[s] as u64 + DEXT[s] as u64);
    }
    let stored_bits = (raw.len() as u64 + 5 * raw.len().div_ceil(65535).max(1) as u64) * 8 + 8;
    if stored_bits < bits {
        let chunks: Vec<&[u8]> = if raw.is_empty() { vec![&[][..]] } else { raw.chunks(65535).collect() };
        let n = chunks.len();
        for (k, ch) in chunks.into_iter().enumerate() {
            bs.put((last && k + 1 == n) as u32, 1);
            bs.put(0, 2);
            bs.flush();
            let len = ch.len() as u16;
            bs.out.extend_from_slice(&len.to_le_bytes());
            bs.out.extend_from_slice(&(!len).to_le_bytes());
            bs.out.extend_from_slice(ch);
        }
        return;
    }
    let lc = canonical_codes(&ll);
    let dc = canonical_codes(&dl);
    let cc = canonical_codes(&cl);
    let huff = |bs: &mut BitSink, code: u32, len: u8| bs.put(reverse_bits(code, len as u32), len as u32);
    bs.put(last as u32, 1);
    bs.put(2, 2);
    bs.put((hlit - 257) as u32, 5);
    bs.put((hdist - 1) as u32, 5);
    bs.put((hclen - 4) as u32, 4);
    for &o in CL_ORDER.iter().take(hclen) {
        bs.put(cl[o] as u32, 3);
    }
    for &(s, v, k) in &rle {
        huff(bs, cc[s as usize], cl[s as usize]);
        if k > 0 {
            bs.put(v, k);
        }
    }
    for s in syms {
        match *s {
            Sym::Lit(b) => huff(bs, lc[b as usize], ll[b as usize]),
            Sym::Match(l, d) => {
                let (c, v, k) = len_code(l);
                huff(bs, lc[c], ll[c]);
                if k > 0 {
                    bs.put(v, k);
                }
                let (c, v, k) = dist_code(d);
                huff(bs, dc[c], dl[c]);
                if k > 0 {
                    bs.put(v, k);
                }
            }
        }
    }
    huff(bs, lc[256], ll[256]);
}

/// Compresses data as raw DEFLATE.
pub fn deflate(data: &[u8]) -> Vec<u8> {
    const WINDOW: usize = 32768;
    const HASH_BITS: u32 = 15;
    const MAX_CHAIN: usize = 96;
    const NICE: usize = 160;
    const BLOCK_SYMS: usize = 1 << 16;
    let n = data.len();
    let mut bs = BitSink { out: Vec::with_capacity(n / 3 + 64), acc: 0, n: 0 };
    let mut head = vec![u32::MAX; 1 << HASH_BITS];
    let mut prev = vec![u32::MAX; WINDOW];
    let hash = |i: usize| -> usize {
        let v = data[i] as u32 | (data[i + 1] as u32) << 8 | (data[i + 2] as u32) << 16;
        (v.wrapping_mul(0x9E37_79B1) >> (32 - HASH_BITS)) as usize
    };
    let mut syms: Vec<Sym> = Vec::with_capacity(BLOCK_SYMS);
    let mut block_start = 0usize;
    let mut i = 0usize;
    let insert = |head: &mut Vec<u32>, prev: &mut Vec<u32>, p: usize| {
        if p + 2 < n {
            let h = hash(p);
            prev[p % WINDOW] = head[h];
            head[h] = p as u32;
        }
    };
    while i < n {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;
        if i + 2 < n {
            let h = hash(i);
            let mut cand = head[h];
            let mut chain = 0;
            let max_len = (n - i).min(258);
            while cand != u32::MAX && chain < MAX_CHAIN {
                let c = cand as usize;
                if c >= i || i - c > WINDOW - 1 {
                    break;
                }
                if data[c + best_len.min(max_len - 1)] == data[i + best_len.min(max_len - 1)] {
                    let mut l = 0;
                    while l < max_len && data[c + l] == data[i + l] {
                        l += 1;
                    }
                    if l > best_len {
                        best_len = l;
                        best_dist = i - c;
                        if l >= NICE || l == max_len {
                            break;
                        }
                    }
                }
                let nxt = prev[c % WINDOW];
                if nxt != u32::MAX && nxt as usize >= c {
                    break;
                }
                cand = nxt;
                chain += 1;
            }
        }
        if best_len >= 3 {
            syms.push(Sym::Match(best_len as u16, best_dist as u16));
            for p in i..i + best_len {
                insert(&mut head, &mut prev, p);
            }
            i += best_len;
        } else {
            syms.push(Sym::Lit(data[i]));
            insert(&mut head, &mut prev, i);
            i += 1;
        }
        if syms.len() >= BLOCK_SYMS {
            write_block(&mut bs, &syms, &data[block_start..i], i >= n);
            syms.clear();
            block_start = i;
        }
    }
    if !syms.is_empty() || n == 0 || block_start < n {
        write_block(&mut bs, &syms, &data[block_start..n], true);
    }
    bs.flush();
    bs.out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_known_values() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b"The quick brown fox jumps over the lazy dog"), 0x414F_A339);
    }

    fn lcg_bytes(n: usize, seed: u64) -> Vec<u8> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (s >> 56) as u8
            })
            .collect()
    }

    #[test]
    fn round_trips() {
        let text: Vec<u8> = (0..20_000).flat_map(|i| format!("[{i},\"row {}\",{}.25],", i % 97, i * 3).into_bytes()).collect();
        let cases: Vec<Vec<u8>> = vec![
            Vec::new(),
            b"a".to_vec(),
            b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_vec(),
            "한글 텍스트 반복 ".repeat(500).into_bytes(),
            text,
            lcg_bytes(200_000, 7),
            vec![0u8; 300_000],
        ];
        for c in &cases {
            let z = deflate(c);
            let back = inflate(&z, c.len()).unwrap();
            assert_eq!(&back, c, "len {}", c.len());
        }
        let z = deflate(&cases[4]);
        assert!(z.len() * 3 < cases[4].len(), "structured text compresses: {} -> {}", cases[4].len(), z.len());
        assert!(deflate(&cases[5]).len() < cases[5].len() + 64, "random data falls back to stored blocks");
    }

    #[test]
    fn limits_and_corruption() {
        let z = deflate(&vec![b'x'; 100_000]);
        assert!(inflate(&z, 99_999).is_err(), "output limit");
        assert!(inflate(&z[..z.len() / 2], 1 << 20).is_err(), "truncated");
        assert!(inflate(&[0xFF, 0xFF, 0xFF], 1 << 20).is_err());
        // a fixed-Huffman stream produced by zlib: "hello hello hello"
        let zlib = [0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0xc8, 0x40, 0x90, 0x00];
        assert_eq!(inflate(&zlib, 100).unwrap(), b"hello hello hello");
    }
}
