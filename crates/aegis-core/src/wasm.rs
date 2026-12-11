//! Fuel-metered WebAssembly 1.0 sandbox for user-defined functions (ported from the C++ engine,
//! same opcodes, limits and messages). It replaces macros: a module has no imports at all (no
//! files, network or OS), linear memory is capped and bounds-checked, and every instruction
//! costs fuel, so an infinite loop ends in `#WASM_LIMIT!` instead of hanging the workbook.
//!
//! Formulas call it as `=WASM("module", "func", args...)` or, for a registered UDF,
//! `=WASM.NAME(args...)`. The `Decimal128Scaled` ABI passes exact decimals as i64 counted in
//! units of 10^-9, so money never takes a detour through floating point.

use crate::sha256::sha256_hex;
use crate::value::{Array, ErrorCode, Value};
use crate::Decimal128;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::sync::Arc;

const VAL_I32: u8 = 0x7F;
const VAL_I64: u8 = 0x7E;
const VAL_F64: u8 = 0x7C;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum WasmAbi {
    #[default]
    Float64,
    /// exact decimals as i64 scaled by 10^9
    Decimal128Scaled,
    /// 2D numeric array ABI v1:
    /// - Each argument `i` is laid out in linear memory as row-major little-endian `f64` values
    ///   and passed as `(ptr: i32, rows: i32, cols: i32)` (scalars become 1x1 arrays).
    /// - If the export returns `f64` (with `3 * nargs` `i32` params), it produces a scalar `f64`.
    /// - If the export returns `i32` (with `3 * nargs + 1` `i32` params, the last being `out_ptr`),
    ///   returning `0` indicates success and the host reads `out_rows: u32` at `out_ptr + 0`,
    ///   `out_cols: u32` at `out_ptr + 4`, and `out_rows * out_cols` `f64` values starting at `out_ptr + 8`.
    ArrayF64,
}

impl WasmAbi {
    pub fn as_str(self) -> &'static str {
        match self {
            WasmAbi::Float64 => "Float64",
            WasmAbi::Decimal128Scaled => "Decimal128Scaled",
            WasmAbi::ArrayF64 => "ArrayF64",
        }
    }

    pub fn parse(s: &str) -> Option<WasmAbi> {
        match s.trim().to_ascii_uppercase().as_str() {
            "FLOAT64" | "F64" | "DOUBLE" => Some(WasmAbi::Float64),
            "DECIMAL128SCALED" | "DECIMAL128" | "DECIMAL" | "I64" => Some(WasmAbi::Decimal128Scaled),
            "ARRAYF64" | "ARRAY" | "MATRIX" => Some(WasmAbi::ArrayF64),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WasmPolicy {
    pub fuel: u64,
    /// 64 KiB pages
    pub max_memory_pages: u32,
    pub max_call_depth: u32,
    pub max_value_stack: usize,
    pub forbid_imports: bool,
}

impl Default for WasmPolicy {
    fn default() -> Self {
        WasmPolicy { fuel: 100_000, max_memory_pages: 16, max_call_depth: 64, max_value_stack: 1024, forbid_imports: true }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WasmResult {
    pub ok: bool,
    /// fuel, memory, stack or call depth cap hit (`#WASM_LIMIT!`)
    pub limit_exceeded: bool,
    pub value: f64,
    pub decimal: Option<Decimal128>,
    pub array: Option<Arc<Array>>,
    pub error: String,
    pub fuel_used: u64,
}

impl WasmResult {
    fn fail(error: impl Into<String>) -> WasmResult {
        WasmResult { error: error.into(), ..Default::default() }
    }

    /// The cell value of a call (`#WASM!` for a trap, `#WASM_LIMIT!` for a limit).
    pub fn to_value(&self) -> Value {
        if !self.ok {
            return Value::err(if self.limit_exceeded { ErrorCode::WasmLimit } else { ErrorCode::WasmTrap });
        }
        if let Some(arr) = &self.array {
            return Value::array(arr.as_ref().clone());
        }
        match self.decimal {
            Some(d) => Value::dec(d),
            None => Value::num(self.value),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WasmUdf {
    /// canonical uppercase name used as `=WASM.<NAME>(...)`
    pub name: String,
    pub module: String,
    pub func: String,
    pub abi: WasmAbi,
    pub description: String,
}

#[derive(Clone, Debug, Default)]
struct FuncType {
    params: Vec<u8>,
    results: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
struct FuncBody {
    type_idx: u32,
    locals: Vec<u8>,
    code: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct WasmModule {
    pub name: String,
    pub binary: Vec<u8>,
    pub sha256: String,
    types: Vec<FuncType>,
    funcs: Vec<FuncBody>,
    pub exports: BTreeMap<String, u32>,
    initial_pages: u32,
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn eof(&self) -> bool {
        self.pos >= self.data.len()
    }
    fn u8(&mut self) -> Option<u8> {
        let b = *self.data.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }
    fn u32(&mut self) -> Option<u32> {
        let mut out = 0u32;
        let mut shift = 0;
        for _ in 0..5 {
            let b = self.u8()?;
            out |= ((b & 0x7F) as u32).checked_shl(shift).unwrap_or(0);
            if b & 0x80 == 0 {
                return Some(out);
            }
            shift += 7;
        }
        None
    }
    fn i32(&mut self) -> Option<i32> {
        let mut res: i32 = 0;
        let mut shift = 0u32;
        for _ in 0..5 {
            let b = self.u8()?;
            res |= ((b & 0x7F) as i32).wrapping_shl(shift);
            shift += 7;
            if b & 0x80 == 0 {
                if shift < 32 && b & 0x40 != 0 {
                    res |= (!0u32).wrapping_shl(shift) as i32;
                }
                return Some(res);
            }
        }
        None
    }
    fn i64(&mut self) -> Option<i64> {
        let mut res: i64 = 0;
        let mut shift = 0u32;
        for _ in 0..10 {
            let b = self.u8()?;
            res |= ((b & 0x7F) as i64).wrapping_shl(shift);
            shift += 7;
            if b & 0x80 == 0 {
                if shift < 64 && b & 0x40 != 0 {
                    res |= (!0u64).wrapping_shl(shift) as i64;
                }
                return Some(res);
            }
        }
        None
    }
    fn f64(&mut self) -> Option<f64> {
        let bytes: [u8; 8] = self.data.get(self.pos..self.pos + 8)?.try_into().ok()?;
        self.pos += 8;
        Some(f64::from_le_bytes(bytes))
    }
    fn string(&mut self) -> Option<String> {
        let n = self.u32()? as usize;
        let s = self.data.get(self.pos..self.pos.checked_add(n)?)?;
        self.pos += n;
        Some(String::from_utf8_lossy(s).into_owned())
    }
    fn left(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }
}

/// Matching `end` (and `else`) of every block / loop / if, keyed by the opening pc.
fn jump_table(code: &[u8]) -> Option<(HashMap<usize, usize>, HashMap<usize, usize>)> {
    let (mut ends, mut elses) = (HashMap::new(), HashMap::new());
    let mut open: Vec<(u8, usize)> = Vec::new();
    let mut r = Reader { data: code, pos: 0 };
    while !r.eof() {
        let pc = r.pos;
        match r.u8()? {
            op @ (0x02..=0x04) => {
                r.u8()?;
                open.push((op, pc));
            }
            0x05 => {
                let top = open.last().filter(|t| t.0 == 0x04)?;
                elses.insert(top.1, pc);
            }
            0x0B => {
                if let Some((_, start)) = open.pop() {
                    ends.insert(start, pc);
                }
            }
            0x0C | 0x0D | 0x10 | 0x20 | 0x21 | 0x22 | 0x3F => {
                r.u32()?;
            }
            0x28 | 0x29 | 0x2B | 0x36 | 0x37 | 0x39 => {
                r.u32()?;
                r.u32()?;
            }
            0x41 => {
                r.i32()?;
            }
            0x42 => {
                r.i64()?;
            }
            0x44 => {
                r.f64()?;
            }
            _ => {}
        }
    }
    open.is_empty().then_some((ends, elses))
}

/// A value on the operand stack: the type and the raw 64 bits (reads of another width
/// reinterpret the bits, as the C++ union does).
#[derive(Clone, Copy, Debug, Default)]
struct Val {
    ty: u8,
    bits: u64,
}

impl Val {
    fn i32(x: i32) -> Val {
        Val { ty: VAL_I32, bits: x as u32 as u64 }
    }
    fn i64(x: i64) -> Val {
        Val { ty: VAL_I64, bits: x as u64 }
    }
    fn f64(x: f64) -> Val {
        Val { ty: VAL_F64, bits: x.to_bits() }
    }
    fn as_i32(self) -> i32 {
        self.bits as u32 as i32
    }
    fn as_i64(self) -> i64 {
        self.bits as i64
    }
    fn as_f64(self) -> f64 {
        f64::from_bits(self.bits)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Block,
    Loop,
    If,
}

#[derive(Clone, Copy)]
struct Label {
    kind: Kind,
    start: usize,
    end: usize,
}

struct Machine<'m> {
    module: &'m WasmModule,
    policy: WasmPolicy,
    fuel: u64,
    limit: bool,
    overflow: bool,
    memory: Vec<u8>,
    stack: Vec<Val>,
}

impl Machine<'_> {
    fn push(&mut self, v: Val) {
        if self.stack.len() >= self.policy.max_value_stack {
            self.overflow = true;
            self.limit = true;
        } else {
            self.stack.push(v);
        }
    }

    fn pop(&mut self) -> Result<Val, String> {
        self.stack.pop().ok_or_else(String::new)
    }

    fn run(&mut self, fidx: u32, args: Vec<Val>, depth: u32) -> Result<(), String> {
        if depth >= self.policy.max_call_depth {
            self.limit = true;
            return Err("WASM call depth limit exceeded".into());
        }
        let m = self.module;
        let f = &m.funcs[fidx as usize];
        let ty = &m.types[f.type_idx as usize];
        if args.len() != ty.params.len() {
            return Err("WASM argument count mismatch".into());
        }
        let mut locals = args;
        locals.extend(f.locals.iter().map(|t| Val { ty: *t, bits: 0 }));
        let (ends, elses) = jump_table(&f.code).ok_or("Malformed WASM control flow")?;
        let mut labels = vec![Label { kind: Kind::Block, start: 0, end: f.code.len().saturating_sub(1) }];
        let mut r = Reader { data: &f.code, pos: 0 };
        while !r.eof() {
            if self.overflow {
                self.limit = true;
                return Err("WASM value stack overflow".into());
            }
            if self.fuel == 0 {
                self.limit = true;
                return Err("WASM fuel exhausted (infinite loop / timeout prevented)".into());
            }
            self.fuel -= 1;
            let pc = r.pos;
            let op = r.u8().ok_or("Unexpected EOF in WASM code")?;
            let end_of = |pc: usize| ends.get(&pc).copied().unwrap_or(0);
            macro_rules! bin {
                ($a:ident, $b:ident, $e:expr) => {{
                    let $b = self.pop()?;
                    let $a = self.pop()?;
                    let v = $e;
                    self.push(v);
                }};
            }
            macro_rules! un {
                ($a:ident, $e:expr) => {{
                    let $a = self.pop()?;
                    let v = $e;
                    self.push(v);
                }};
            }
            match op {
                0x00 => return Err("WASM unreachable executed".into()),
                0x01 => {}
                0x02 | 0x03 => {
                    r.u8();
                    labels.push(Label { kind: if op == 0x02 { Kind::Block } else { Kind::Loop }, start: r.pos, end: end_of(pc) });
                }
                0x04 => {
                    r.u8();
                    let cond = self.pop().map_err(|_| "Stack underflow on if".to_string())?;
                    if cond.as_i32() != 0 {
                        labels.push(Label { kind: Kind::If, start: r.pos, end: end_of(pc) });
                    } else if let Some(&e) = elses.get(&pc) {
                        labels.push(Label { kind: Kind::If, start: e + 1, end: end_of(pc) });
                        r.pos = e + 1;
                    } else {
                        r.pos = end_of(pc) + 1;
                    }
                }
                0x05 => {
                    let l = labels.pop().ok_or("Unexpected else")?;
                    r.pos = l.end + 1;
                }
                0x0B => {
                    if labels.len() <= 1 {
                        return Ok(());
                    }
                    labels.pop();
                }
                0x0C | 0x0D => {
                    let d = r.u32().unwrap_or(0) as usize;
                    if op == 0x0D {
                        let cond = self.pop().map_err(|_| "Stack underflow on br_if".to_string())?;
                        if cond.as_i32() == 0 {
                            continue;
                        }
                    }
                    if d == labels.len() - 1 {
                        return Ok(());
                    }
                    if d >= labels.len() {
                        return Err("Invalid branch depth".into());
                    }
                    let ti = labels.len() - 1 - d;
                    let l = labels[ti];
                    if l.kind == Kind::Loop {
                        labels.truncate(ti + 1);
                        r.pos = l.start;
                    } else {
                        labels.truncate(ti);
                        r.pos = l.end + 1;
                    }
                }
                0x0F => return Ok(()),
                0x10 => {
                    let callee = r.u32().unwrap_or(u32::MAX);
                    let cf = m.funcs.get(callee as usize).ok_or("Invalid callee")?;
                    let np = m.types[cf.type_idx as usize].params.len();
                    let mut cargs = vec![Val::default(); np];
                    for k in (0..np).rev() {
                        cargs[k] = self.pop().map_err(|_| "Stack underflow on call".to_string())?;
                    }
                    self.run(callee, cargs, depth + 1)?;
                }
                0x1A => {
                    self.pop().map_err(|_| "Underflow".to_string())?;
                }
                0x20 => {
                    let i = r.u32().unwrap_or(u32::MAX) as usize;
                    let v = *locals.get(i).ok_or("local.get fault")?;
                    if self.stack.len() >= self.policy.max_value_stack {
                        self.push(v);
                        return Err("local.get fault".into());
                    }
                    self.push(v);
                }
                0x21 => {
                    let i = r.u32().unwrap_or(u32::MAX) as usize;
                    if i >= locals.len() {
                        return Err("local.set fault".into());
                    }
                    locals[i] = self.pop().map_err(|_| "local.set fault".to_string())?;
                }
                0x22 => {
                    let i = r.u32().unwrap_or(u32::MAX) as usize;
                    match (locals.get_mut(i), self.stack.last()) {
                        (Some(slot), Some(top)) => *slot = *top,
                        _ => return Err("local.tee fault".into()),
                    }
                }
                0x28 | 0x29 | 0x2B => {
                    r.u32();
                    let off = r.u32().unwrap_or(0) as u64;
                    let addr = self.pop().map_err(|_| "Stack underflow on load".to_string())?;
                    let eff = addr.as_i32() as u32 as u64 + off;
                    let sz = if op == 0x28 { 4 } else { 8 };
                    if eff + sz > self.memory.len() as u64 {
                        return Err("WASM memory out-of-bounds read trap".into());
                    }
                    let b = &self.memory[eff as usize..(eff + sz) as usize];
                    let v = match op {
                        0x28 => Val::i32(i32::from_le_bytes(b.try_into().expect("4 bytes"))),
                        0x29 => Val::i64(i64::from_le_bytes(b.try_into().expect("8 bytes"))),
                        _ => Val::f64(f64::from_le_bytes(b.try_into().expect("8 bytes"))),
                    };
                    self.push(v);
                }
                0x36 | 0x37 | 0x39 => {
                    r.u32();
                    let off = r.u32().unwrap_or(0) as u64;
                    let (val, addr) = match (self.pop(), self.pop()) {
                        (Ok(v), Ok(a)) => (v, a),
                        _ => return Err("Stack underflow on store".into()),
                    };
                    let eff = addr.as_i32() as u32 as u64 + off;
                    let sz = if op == 0x36 { 4 } else { 8 };
                    if eff + sz > self.memory.len() as u64 {
                        return Err("WASM memory out-of-bounds write trap".into());
                    }
                    let bytes = val.bits.to_le_bytes();
                    self.memory[eff as usize..(eff + sz) as usize].copy_from_slice(&bytes[..sz as usize]);
                }
                0x3F => {
                    r.u32();
                    let pages = (self.memory.len() / 65536) as i32;
                    self.push(Val::i32(pages));
                }
                0x41 => {
                    let v = r.i32().unwrap_or(0);
                    self.push(Val::i32(v));
                }
                0x42 => {
                    let v = r.i64().unwrap_or(0);
                    self.push(Val::i64(v));
                }
                0x44 => {
                    let v = r.f64().unwrap_or(0.0);
                    self.push(Val::f64(v));
                }
                0x45 => un!(a, Val::i32((a.as_i32() == 0) as i32)),
                0x46 | 0x47 | 0x48 | 0x4A | 0x4C | 0x4E => bin!(a, b, {
                    let (x, y) = (a.as_i32(), b.as_i32());
                    Val::i32(match op {
                        0x46 => x == y,
                        0x47 => x != y,
                        0x48 => x < y,
                        0x4A => x > y,
                        0x4C => x <= y,
                        _ => x >= y,
                    } as i32)
                }),
                0x6A => bin!(a, b, Val::i32(a.as_i32().wrapping_add(b.as_i32()))),
                0x6B => bin!(a, b, Val::i32(a.as_i32().wrapping_sub(b.as_i32()))),
                0x6C => bin!(a, b, Val::i32(a.as_i32().wrapping_mul(b.as_i32()))),
                0x6D => {
                    let (b, a) = (self.pop()?, self.pop()?);
                    let v = a.as_i32().checked_div(b.as_i32()).ok_or("i32 div trap")?;
                    self.push(Val::i32(v));
                }
                0x50 => un!(a, Val::i32((a.as_i64() == 0) as i32)),
                0x51 | 0x52 | 0x53 | 0x55 | 0x57 | 0x59 => bin!(a, b, {
                    let (x, y) = (a.as_i64(), b.as_i64());
                    Val::i32(match op {
                        0x51 => x == y,
                        0x52 => x != y,
                        0x53 => x < y,
                        0x55 => x > y,
                        0x57 => x <= y,
                        _ => x >= y,
                    } as i32)
                }),
                0x7C => bin!(a, b, Val::i64(a.as_i64().wrapping_add(b.as_i64()))),
                0x7D => bin!(a, b, Val::i64(a.as_i64().wrapping_sub(b.as_i64()))),
                0x7E => bin!(a, b, Val::i64(a.as_i64().wrapping_mul(b.as_i64()))),
                0x7F => {
                    let (b, a) = (self.pop()?, self.pop()?);
                    let v = a.as_i64().checked_div(b.as_i64()).ok_or("i64 div trap")?;
                    self.push(Val::i64(v));
                }
                0x81 => {
                    let (b, a) = (self.pop()?, self.pop()?);
                    if b.as_i64() == 0 {
                        return Err("i64 rem by zero".into());
                    }
                    self.push(Val::i64(a.as_i64().wrapping_rem(b.as_i64())));
                }
                0x61..=0x66 => bin!(a, b, {
                    let (x, y) = (a.as_f64(), b.as_f64());
                    Val::i32(match op {
                        0x61 => x == y,
                        0x62 => x != y,
                        0x63 => x < y,
                        0x64 => x > y,
                        0x65 => x <= y,
                        _ => x >= y,
                    } as i32)
                }),
                0x99 => un!(a, Val::f64(a.as_f64().abs())),
                0x9A => un!(a, Val::f64(-a.as_f64())),
                0x9F => un!(a, Val::f64(a.as_f64().sqrt())),
                0xA0 => bin!(a, b, Val::f64(a.as_f64() + b.as_f64())),
                0xA1 => bin!(a, b, Val::f64(a.as_f64() - b.as_f64())),
                0xA2 => bin!(a, b, Val::f64(a.as_f64() * b.as_f64())),
                0xA3 => bin!(a, b, Val::f64(a.as_f64() / b.as_f64())),
                0xA7 => un!(a, Val::i32(a.as_i64() as i32)),
                0xAD => un!(a, Val::i64(a.as_i32() as i64)),
                0xB0 => {
                    let a = self.pop()?.as_f64();
                    if !(-9223372036854775808.0..9223372036854775808.0).contains(&a) {
                        return Err("i64.trunc_f64_s: invalid conversion".into());
                    }
                    self.push(Val::i64(a as i64));
                }
                0xB7 => un!(a, Val::f64(a.as_i32() as f64)),
                0xB9 => un!(a, Val::f64(a.as_i64() as f64)),
                0xAA => {
                    let a = self.pop()?.as_f64();
                    if !(a > -2147483649.0 && a < 2147483648.0) {
                        return Err("i32.trunc_f64_s: invalid conversion".into());
                    }
                    self.push(Val::i32(a as i32));
                }
                _ => return Err("Unsupported WASM opcode".into()),
            }
        }
        Ok(())
    }
}

/// Registered modules and UDFs.
#[derive(Clone, Debug, Default)]
pub struct WasmSandbox {
    pub policy: WasmPolicy,
    modules: BTreeMap<String, WasmModule>,
    udfs: BTreeMap<String, WasmUdf>,
}

impl WasmSandbox {
    pub fn is_empty(&self) -> bool {
        self.modules.is_empty() && self.udfs.is_empty()
    }

    /// Validates and registers a module (no imports, memory within the page cap).
    pub fn register_module(&mut self, name: &str, bin: &[u8]) -> Result<(), String> {
        if bin.len() < 8 {
            return Err("Invalid WASM binary: too short".into());
        }
        if bin[..4] != [0x00, 0x61, 0x73, 0x6D] {
            return Err("Invalid WASM magic header (expected \\0asm)".into());
        }
        if bin[4..8] != [1, 0, 0, 0] {
            return Err("Unsupported WASM version (expected 1)".into());
        }
        let bad = |s: &str| Err(s.to_string());
        let mut m = WasmModule { name: name.into(), initial_pages: 1, ..Default::default() };
        let mut r = Reader { data: bin, pos: 8 };
        let mut code_seen = false;
        while !r.eof() {
            let Some(id) = r.u8() else { break };
            let size = match r.u32() {
                Some(s) if r.pos + s as usize <= bin.len() => s as usize,
                _ => return bad("Truncated WASM section"),
            };
            let mut s = Reader { data: &bin[r.pos..r.pos + size], pos: 0 };
            r.pos += size;
            match id {
                1 => {
                    let n = s.u32().ok_or("Bad Type section")?;
                    for _ in 0..n {
                        if s.u8() != Some(0x60) {
                            return bad("Expected func type 0x60");
                        }
                        let mut ft = FuncType::default();
                        let np = s.u32().filter(|n| *n as usize <= s.left()).ok_or("Bad Type section")?;
                        for _ in 0..np {
                            ft.params.push(s.u8().ok_or("Malformed WASM module")?);
                        }
                        let nr = s.u32().filter(|n| *n as usize <= s.left()).ok_or("Bad Type section")?;
                        for _ in 0..nr {
                            ft.results.push(s.u8().ok_or("Malformed WASM module")?);
                        }
                        m.types.push(ft);
                    }
                }
                2 => {
                    if s.u32().is_some_and(|n| n > 0) && self.policy.forbid_imports {
                        return bad("Security policy forbids WASM host imports (zero filesystem/network/OS capability)");
                    }
                }
                3 => {
                    let n = s.u32().filter(|n| *n as usize <= s.left()).ok_or("Bad Function section")?;
                    for _ in 0..n {
                        let t = s.u32().filter(|t| (*t as usize) < m.types.len()).ok_or("Invalid function type index")?;
                        m.funcs.push(FuncBody { type_idx: t, ..Default::default() });
                    }
                }
                5 => {
                    let n = s.u32().filter(|n| *n <= 1).ok_or("Invalid memory count")?;
                    if n == 1 {
                        let flags = s.u8().ok_or("Malformed WASM module")?;
                        let min = s.u32().ok_or("Malformed WASM module")?;
                        if flags & 1 != 0 {
                            s.u32().ok_or("Malformed WASM module")?;
                        }
                        if min > self.policy.max_memory_pages {
                            return bad("WASM memory exceeds sandbox page limit");
                        }
                        m.initial_pages = min;
                    }
                }
                7 => {
                    let n = s.u32().ok_or("Bad Export section")?;
                    for _ in 0..n {
                        let (Some(ename), Some(kind), Some(idx)) = (s.string(), s.u8(), s.u32()) else { return bad("Bad export entry") };
                        if kind == 0 {
                            m.exports.insert(ename, idx);
                        }
                    }
                }
                10 => {
                    let n = s.u32().filter(|n| *n as usize == m.funcs.len()).ok_or("Code section function count mismatch")?;
                    code_seen = true;
                    for f in m.funcs.iter_mut().take(n as usize) {
                        let len = match s.u32() {
                            Some(l) if s.pos + l as usize <= s.data.len() => l as usize,
                            _ => return bad("Truncated WASM function body"),
                        };
                        let mut body = Reader { data: &s.data[s.pos..s.pos + len], pos: 0 };
                        s.pos += len;
                        let groups = body.u32().ok_or("Malformed WASM module")?;
                        for _ in 0..groups {
                            let (Some(cnt), Some(vt)) = (body.u32(), body.u8()) else { return bad("Malformed WASM module") };
                            if cnt > 256 || f.locals.len() + cnt as usize > 1024 {
                                return bad("Too many locals");
                            }
                            f.locals.extend(std::iter::repeat_n(vt, cnt as usize));
                        }
                        f.code = body.data[body.pos..].to_vec();
                    }
                }
                _ => {}
            }
        }
        if !m.funcs.is_empty() && !code_seen {
            return bad("WASM module declares functions without a Code section");
        }
        m.binary = bin.to_vec();
        m.sha256 = sha256_hex(bin);
        self.modules.insert(name.to_string(), m);
        Ok(())
    }

    /// Registers a module only when its SHA-256 matches (a module stored in a file).
    pub fn register_module_verified(&mut self, name: &str, bin: &[u8], sha256: &str) -> Result<(), String> {
        let actual = sha256_hex(bin);
        if !sha256.eq_ignore_ascii_case(&actual) {
            return Err(format!("WASM SHA-256 mismatch for module '{name}' (expected {sha256}, got {actual})"));
        }
        self.register_module(name, bin)
    }

    pub fn unregister_module(&mut self, name: &str) -> bool {
        let removed = self.modules.remove(name).is_some();
        if removed {
            self.udfs.retain(|_, u| u.module != name);
        }
        removed
    }

    pub fn module(&self, name: &str) -> Option<&WasmModule> {
        self.modules.get(name).or_else(|| self.modules.values().find(|m| m.name.eq_ignore_ascii_case(name)))
    }

    pub fn modules(&self) -> impl Iterator<Item = &WasmModule> {
        self.modules.values()
    }

    fn export<'m>(m: &'m WasmModule, func: &str) -> Option<(&'m str, u32)> {
        m.exports
            .get_key_value(func)
            .or_else(|| m.exports.iter().find(|(k, _)| k.eq_ignore_ascii_case(func)))
            .filter(|(_, i)| (**i as usize) < m.funcs.len())
            .map(|(k, i)| (k.as_str(), *i))
    }

    /// Registers `=WASM.<NAME>(...)`.
    pub fn register_udf(&mut self, name: &str, module: &str, func: &str, abi: WasmAbi, description: &str) -> Result<(), String> {
        let canonical = name.trim().to_ascii_uppercase();
        if canonical.is_empty() {
            return Err("WASM UDF name cannot be empty".into());
        }
        if !canonical.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.') {
            return Err(format!("Invalid character in WASM UDF name: {canonical}"));
        }
        let m = self.module(module).ok_or_else(|| format!("WASM module not found: {module}"))?;
        let (export, idx) = Self::export(m, func).ok_or_else(|| format!("WASM exported function not found: {func}"))?;
        if abi == WasmAbi::Decimal128Scaled {
            let ty = &m.types[m.funcs[idx as usize].type_idx as usize];
            if ty.params.iter().any(|p| *p != VAL_I64) {
                return Err("Decimal128Scaled ABI requires all WASM parameters to be i64 (10^9 scaled)".into());
            }
            if ty.results.first().is_some_and(|r| *r != VAL_I64) {
                return Err("Decimal128Scaled ABI requires WASM return value to be i64 (10^9 scaled)".into());
            }
        }
        let udf = WasmUdf { name: canonical.clone(), module: m.name.clone(), func: export.to_string(), abi, description: description.into() };
        self.udfs.insert(canonical, udf);
        Ok(())
    }

    pub fn unregister_udf(&mut self, name: &str) -> bool {
        self.udfs.remove(&name.trim().to_ascii_uppercase()).is_some()
    }

    pub fn udf(&self, name: &str) -> Option<&WasmUdf> {
        self.udfs.get(&name.trim().to_ascii_uppercase())
    }

    pub fn udfs(&self) -> impl Iterator<Item = &WasmUdf> {
        self.udfs.values()
    }

    pub fn call_udf(&self, name: &str, args: &[Value], fuel: u64) -> WasmResult {
        match self.udf(name) {
            Some(u) => self.call(&u.module, &u.func, args, u.abi, fuel),
            None => WasmResult::fail(format!("Registered WASM UDF not found: {name}")),
        }
    }

    /// Calls an exported function (`fuel` 0 = the policy default).
    pub fn call(&self, module: &str, func: &str, args: &[Value], abi: WasmAbi, fuel: u64) -> WasmResult {
        if abi == WasmAbi::ArrayF64 {
            return self.call_array(module, func, args, fuel);
        }
        let Some(m) = self.module(module) else { return WasmResult::fail(format!("WASM module not found: {module}")) };
        let Some((_, idx)) = Self::export(m, func) else { return WasmResult::fail(format!("WASM exported function not found: {func}")) };
        let fuel_max = if fuel > 0 { fuel } else { self.policy.fuel };
        if m.initial_pages > self.policy.max_memory_pages {
            return WasmResult { limit_exceeded: true, ..WasmResult::fail("WASM memory exceeds sandbox page limit") };
        }
        let ty = &m.types[m.funcs[idx as usize].type_idx as usize];
        if args.len() != ty.params.len() {
            return WasmResult::fail("WASM function parameter count mismatch");
        }
        let mut init = Vec::with_capacity(args.len());
        for (a, &pt) in args.iter().zip(&ty.params) {
            if abi == WasmAbi::Decimal128Scaled && pt == VAL_I64 {
                let Some(d) = a.as_decimal() else { return WasmResult::fail("WASM Decimal128Scaled argument is not numeric") };
                let (mag, neg) = d.raw();
                let scaled = if neg { i64::try_from(mag).ok().map(|v| -v).or((mag == 1u128 << 63).then_some(i64::MIN)) } else { i64::try_from(mag).ok() };
                let Some(scaled) = scaled else { return WasmResult::fail("WASM Decimal128Scaled argument overflowed i64 range") };
                init.push(Val::i64(scaled));
                continue;
            }
            let Some(d) = a.as_f64() else { return WasmResult::fail("WASM numeric argument expected") };
            let fits = match pt {
                VAL_I32 => d > -2147483649.0 && d < 2147483648.0,
                VAL_I64 => (-9223372036854775808.0..9223372036854775808.0).contains(&d),
                _ => true,
            };
            if !fits {
                return WasmResult::fail("WASM integer argument out of range");
            }
            init.push(match pt {
                VAL_I32 => Val::i32(d as i32),
                VAL_I64 => Val::i64(d as i64),
                _ => Val::f64(d),
            });
        }
        let mut mc = Machine {
            module: m,
            policy: self.policy,
            fuel: fuel_max,
            limit: false,
            overflow: false,
            memory: vec![0; m.initial_pages as usize * 65536],
            stack: Vec::with_capacity(64),
        };
        let run = mc.run(idx, init, 0);
        let run = match run {
            Ok(()) if mc.overflow => Err("WASM value stack overflow".to_string()),
            other => other,
        };
        let fuel_used = fuel_max - mc.fuel;
        if let Err(e) = run {
            let limit = mc.limit || mc.overflow;
            return WasmResult {
                limit_exceeded: limit,
                fuel_used,
                ..WasmResult::fail(if e.is_empty() { "WASM value stack underflow".to_string() } else { e })
            };
        }
        let mut res = WasmResult { ok: true, fuel_used, ..Default::default() };
        if ty.results.is_empty() {
            if abi == WasmAbi::Decimal128Scaled {
                res.decimal = Some(Decimal128::ZERO);
            }
            return res;
        }
        let Some(out) = mc.stack.last().copied() else { return WasmResult { fuel_used, ..WasmResult::fail("Missing WASM return value") } };
        match out.ty {
            VAL_I64 if abi == WasmAbi::Decimal128Scaled => {
                let v = out.as_i64();
                let d = Decimal128::from_raw(v.unsigned_abs() as u128, v < 0);
                res.decimal = Some(d);
                res.value = d.to_f64();
            }
            VAL_I32 => res.value = out.as_i32() as f64,
            VAL_I64 => res.value = out.as_i64() as f64,
            _ => res.value = out.as_f64(),
        }
        res
    }

    /// Calls an exported function using the `ArrayF64` ABI v1 (pointer + rows + cols per argument,
    /// and either a scalar `f64` return or an `out_ptr` returning `(rows: u32, cols: u32, f64[])`).
    pub fn call_array(&self, module: &str, func: &str, args: &[Value], fuel: u64) -> WasmResult {
        let Some(m) = self.module(module) else { return WasmResult::fail(format!("WASM module not found: {module}")) };
        let Some((_, idx)) = Self::export(m, func) else { return WasmResult::fail(format!("WASM exported function not found: {func}")) };
        let fuel_max = if fuel > 0 { fuel } else { self.policy.fuel };
        if m.initial_pages > self.policy.max_memory_pages {
            return WasmResult { limit_exceeded: true, ..WasmResult::fail("WASM memory exceeds sandbox page limit") };
        }
        if m.initial_pages == 0 {
            return WasmResult::fail("WASM ArrayF64 module must declare linear memory");
        }
        let ty = &m.types[m.funcs[idx as usize].type_idx as usize];
        let wants_out_ptr = ty.params.len() == args.len() * 3 + 1 && ty.results.as_slice() == [VAL_I32];
        let scalar_ret = ty.params.len() == args.len() * 3 && ty.results.as_slice() == [VAL_F64];
        if (!wants_out_ptr && !scalar_ret) || ty.params.iter().any(|&p| p != VAL_I32) {
            return WasmResult::fail("WASM ArrayF64 signature must be (ptr, rows, cols, ..., [out_ptr]) -> i32|f64");
        }
        let mut memory = vec![0u8; m.initial_pages as usize * 65536];
        let mut cursor: usize = 1024; // leave 0..1024 for module scratch
        let mut init = Vec::with_capacity(ty.params.len());
        for a in args {
            let (rows, cols, elems): (usize, usize, Vec<f64>) = match a {
                Value::Array(arr) => {
                    let mut v = Vec::with_capacity(arr.data.len());
                    for x in &arr.data {
                        let Some(n) = x.as_f64() else { return WasmResult::fail("WASM ArrayF64 element is not numeric") };
                        v.push(n);
                    }
                    (arr.rows, arr.cols, v)
                }
                v => {
                    let Some(n) = v.as_f64() else { return WasmResult::fail("WASM ArrayF64 argument is not numeric") };
                    (1, 1, vec![n])
                }
            };
            let bytes_needed = elems.len().saturating_mul(8);
            if cursor.checked_add(bytes_needed).is_none_or(|end| end > memory.len()) {
                return WasmResult { limit_exceeded: true, ..WasmResult::fail("WASM ArrayF64 input exceeds linear memory") };
            }
            let ptr = cursor;
            for (k, &x) in elems.iter().enumerate() {
                memory[ptr + k * 8..ptr + (k + 1) * 8].copy_from_slice(&x.to_le_bytes());
            }
            cursor = (cursor + bytes_needed + 7) & !7;
            init.push(Val::i32(ptr as i32));
            init.push(Val::i32(rows as i32));
            init.push(Val::i32(cols as i32));
        }
        let out_ptr = cursor;
        if wants_out_ptr {
            if out_ptr + 8 > memory.len() {
                return WasmResult { limit_exceeded: true, ..WasmResult::fail("WASM ArrayF64 output buffer exceeds linear memory") };
            }
            init.push(Val::i32(out_ptr as i32));
        }
        let mut mc = Machine { module: m, policy: self.policy, fuel: fuel_max, limit: false, overflow: false, memory, stack: Vec::with_capacity(64) };
        let run = mc.run(idx, init, 0);
        let run = match run {
            Ok(()) if mc.overflow => Err("WASM value stack overflow".to_string()),
            other => other,
        };
        let fuel_used = fuel_max - mc.fuel;
        if let Err(e) = run {
            let limit = mc.limit || mc.overflow;
            return WasmResult {
                limit_exceeded: limit,
                fuel_used,
                ..WasmResult::fail(if e.is_empty() { "WASM value stack underflow".to_string() } else { e })
            };
        }
        let Some(ret) = mc.stack.last().copied() else { return WasmResult { fuel_used, ..WasmResult::fail("Missing WASM return value") } };
        if scalar_ret {
            return WasmResult { ok: true, value: ret.as_f64(), fuel_used, ..Default::default() };
        }
        let status = ret.as_i32();
        if status != 0 {
            return WasmResult { fuel_used, ..WasmResult::fail(format!("WASM ArrayF64 function returned error status {status}")) };
        }
        let out_rows = u32::from_le_bytes(mc.memory[out_ptr..out_ptr + 4].try_into().expect("4 bytes")) as usize;
        let out_cols = u32::from_le_bytes(mc.memory[out_ptr + 4..out_ptr + 8].try_into().expect("4 bytes")) as usize;
        let Some(total) = out_rows.checked_mul(out_cols) else {
            return WasmResult { fuel_used, ..WasmResult::fail("WASM ArrayF64 output dimensions overflow") };
        };
        if total == 0 || total > 65_536 {
            return WasmResult { fuel_used, ..WasmResult::fail("WASM ArrayF64 output dimensions out of range") };
        }
        let data_start = out_ptr + 8;
        let Some(data_end) = total.checked_mul(8).and_then(|n| data_start.checked_add(n)) else {
            return WasmResult { limit_exceeded: true, fuel_used, ..WasmResult::fail("WASM ArrayF64 output out of memory bounds") };
        };
        if data_end > mc.memory.len() {
            return WasmResult { limit_exceeded: true, fuel_used, ..WasmResult::fail("WASM ArrayF64 output out of memory bounds") };
        }
        let mut data = Vec::with_capacity(total);
        for k in 0..total {
            let off = data_start + k * 8;
            let x = f64::from_le_bytes(mc.memory[off..off + 8].try_into().expect("8 bytes"));
            data.push(Value::num(x));
        }
        let first = data.first().and_then(Value::as_f64).unwrap_or(0.0);
        WasmResult { ok: true, value: first, array: Some(Arc::new(Array::new(out_rows, out_cols, data))), fuel_used, ..Default::default() }
    }

    /// A formula call: `module` empty for `=WASM.NAME(...)`, which may also name `MOD.FUNC`.
    pub fn formula_call(&self, module: &str, func: &str, args: &[Value]) -> Value {
        let r = if module.is_empty() {
            self.call_udf(func, args, 0)
        } else {
            let dotted = format!("{}.{}", module.to_ascii_uppercase(), func.to_ascii_uppercase());
            if self.udf(&dotted).is_some() {
                self.call_udf(&dotted, args, 0)
            } else {
                self.call(module, func, args, WasmAbi::Float64, 0)
            }
        };
        r.to_value()
    }
}

/// Small WebAssembly 1.0 modules for demos and tests (the C++ `WasmModuleBuilder`).
pub mod samples {
    fn uleb(out: &mut Vec<u8>, mut v: u32) {
        loop {
            let mut b = (v & 0x7F) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn sleb64(out: &mut Vec<u8>, mut v: i64) {
        loop {
            let byte = (v & 0x7F) as u8;
            v >>= 7;
            let sign = byte & 0x40 != 0;
            if (v == 0 && !sign) || (v == -1 && sign) {
                out.push(byte);
                return;
            }
            out.push(byte | 0x80);
        }
    }

    fn section(out: &mut Vec<u8>, id: u8, body: &[u8]) {
        out.push(id);
        uleb(out, body.len() as u32);
        out.extend_from_slice(body);
    }

    /// One exported function: `sig` is the type section body, `memory` an optional memory section.
    fn module(sig: &[u8], memory: Option<&[u8]>, export: &str, body: &[u8]) -> Vec<u8> {
        let mut bin = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
        section(&mut bin, 1, sig);
        section(&mut bin, 3, &[1, 0]);
        if let Some(m) = memory {
            section(&mut bin, 5, m);
        }
        let mut exp = vec![1];
        uleb(&mut exp, export.len() as u32);
        exp.extend_from_slice(export.as_bytes());
        exp.extend_from_slice(&[0, 0]);
        section(&mut bin, 7, &exp);
        let mut code = vec![1];
        uleb(&mut code, body.len() as u32);
        code.extend_from_slice(body);
        section(&mut bin, 10, &code);
        bin
    }

    /// `calc_tax(amount: f64, rate: f64) -> f64 = amount * rate`
    pub fn tax_calculator() -> Vec<u8> {
        module(&[1, 0x60, 2, 0x7C, 0x7C, 1, 0x7C], None, "calc_tax", &[0x00, 0x20, 0x00, 0x20, 0x01, 0xA2, 0x0B])
    }

    /// `spin() -> i32` loops forever (ends in the fuel limit).
    pub fn infinite_loop() -> Vec<u8> {
        module(&[1, 0x60, 0, 1, 0x7F], None, "spin", &[0x00, 0x03, 0x40, 0x0C, 0x00, 0x0B, 0x41, 0x00, 0x0B])
    }

    /// `read_oob() -> i32` reads past its one page of memory (traps).
    pub fn oob_memory_read() -> Vec<u8> {
        module(&[1, 0x60, 0, 1, 0x7F], Some(&[1, 0x00, 1]), "read_oob", &[0x00, 0x41, 0x80, 0x80, 0x08, 0x28, 0x02, 0x00, 0x0B])
    }

    /// Imports `wasi_snapshot_preview1.fd_write` (refused).
    pub fn with_host_import() -> Vec<u8> {
        let mut bin = vec![0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00];
        section(&mut bin, 1, &[1, 0x60, 0, 0]);
        let mut imp = vec![1];
        for s in ["wasi_snapshot_preview1", "fd_write"] {
            uleb(&mut imp, s.len() as u32);
            imp.extend_from_slice(s.as_bytes());
        }
        imp.extend_from_slice(&[0, 0]);
        section(&mut bin, 2, &imp);
        bin
    }

    /// `mem_add(a: f64, b: f64) -> f64`: stores a, loads it back, returns a + b + 1.5.
    pub fn memory_sum_demo() -> Vec<u8> {
        let mut body = vec![0x00, 0x41, 0x00, 0x20, 0x00, 0x39, 0x03, 0x00, 0x41, 0x00, 0x2B, 0x03, 0x00, 0x20, 0x01, 0xA0, 0x44];
        body.extend_from_slice(&1.5f64.to_le_bytes());
        body.extend_from_slice(&[0xA0, 0x0B]);
        module(&[1, 0x60, 2, 0x7C, 0x7C, 1, 0x7C], Some(&[1, 0x00, 1]), "mem_add", &body)
    }

    /// `dec_add(a: i64, b: i64) -> i64` (Decimal128Scaled ABI)
    pub fn decimal_scaled_add() -> Vec<u8> {
        module(&[1, 0x60, 2, 0x7E, 0x7E, 1, 0x7E], None, "dec_add", &[0x00, 0x20, 0x00, 0x20, 0x01, 0x7C, 0x0B])
    }

    /// `dec_fee(amount, rate) -> amount * (rate / 1000) / 1_000_000` (Decimal128Scaled ABI)
    pub fn decimal_fee_calculator() -> Vec<u8> {
        let mut body = vec![0x00, 0x20, 0x00, 0x20, 0x01, 0x42];
        sleb64(&mut body, 1000);
        body.extend_from_slice(&[0x7F, 0x7E, 0x42]);
        sleb64(&mut body, 1_000_000);
        body.extend_from_slice(&[0x7F, 0x0B]);
        module(&[1, 0x60, 2, 0x7E, 0x7E, 1, 0x7E], None, "dec_fee", &body)
    }

    /// `scale2(in_ptr: i32, rows: i32, cols: i32, out_ptr: i32) -> i32` (`ArrayF64` ABI):
    /// doubles every element of the input matrix and writes `[rows, cols, elem*2...]` at `out_ptr`.
    pub fn array_scale_two() -> Vec<u8> {
        // locals: 0=in_ptr, 1=rows, 2=cols, 3=out_ptr; declared: 4=i (i32), 5=n (i32)
        let mut body: Vec<u8> = vec![
            0x01, 0x02, 0x7F, // 1 local decl: 2 x i32 (locals 4, 5)
            // out_ptr[0] = rows
            0x20, 0x03, 0x20, 0x01, 0x36, 0x02, 0x00, // out_ptr[4] = cols
            0x20, 0x03, 0x20, 0x02, 0x36, 0x02, 0x04, // n = rows * cols
            0x20, 0x01, 0x20, 0x02, 0x6C, 0x21, 0x05, // i = 0
            0x41, 0x00, 0x21, 0x04, // block { loop {
            0x02, 0x40, 0x03, 0x40, //   br_if 1 (i >= n)
            0x20, 0x04, 0x20, 0x05, 0x4E, 0x0D, 0x01, //   dst = out_ptr + 8 + i*8
            0x20, 0x03, 0x41, 0x08, 0x6A, 0x20, 0x04, 0x41, 0x08, 0x6C, 0x6A, //   val = f64.load(in_ptr + i*8) * 2.0
            0x20, 0x00, 0x20, 0x04, 0x41, 0x08, 0x6C, 0x6A, 0x2B, 0x03, 0x00, 0x44,
        ];
        body.extend_from_slice(&2.0f64.to_le_bytes());
        body.extend_from_slice(&[
            0xA2, // f64.mul
            0x39, 0x03, 0x00, // f64.store
            //   i = i + 1; br 0
            0x20, 0x04, 0x41, 0x01, 0x6A, 0x21, 0x04, 0x0C, 0x00, // }} return 0
            0x0B, 0x0B, 0x41, 0x00, 0x0B,
        ]);
        module(&[1, 0x60, 4, 0x7F, 0x7F, 0x7F, 0x7F, 1, 0x7F], Some(&[1, 0x00, 2]), "scale2", &body)
    }

    /// `sum_arr(in_ptr: i32, rows: i32, cols: i32) -> f64` (`ArrayF64` scalar-return ABI):
    /// sums all elements of an input matrix.
    pub fn array_sum() -> Vec<u8> {
        // params: 0=in_ptr, 1=rows, 2=cols; locals: 3=i(i32), 4=n(i32), 5=acc(f64)
        let mut body: Vec<u8> = vec![
            0x02, 0x02, 0x7F, 0x01, 0x7C, // 2 decls: 2 x i32 (3,4), 1 x f64 (5)
            // n = rows * cols
            0x20, 0x01, 0x20, 0x02, 0x6C, 0x21, 0x04, // i = 0; acc = 0.0
            0x41, 0x00, 0x21, 0x03, 0x44,
        ];
        body.extend_from_slice(&0.0f64.to_le_bytes());
        body.extend_from_slice(&[
            0x21, 0x05, // block { loop {
            0x02, 0x40, 0x03, 0x40, //   br_if 1 (i >= n)
            0x20, 0x03, 0x20, 0x04, 0x4E, 0x0D, 0x01, //   acc = acc + f64.load(in_ptr + i*8)
            0x20, 0x05, 0x20, 0x00, 0x20, 0x03, 0x41, 0x08, 0x6C, 0x6A, 0x2B, 0x03, 0x00, 0xA0, 0x21, 0x05, //   i = i + 1; br 0
            0x20, 0x03, 0x41, 0x01, 0x6A, 0x21, 0x03, 0x0C, 0x00, // }} return acc
            0x0B, 0x0B, 0x20, 0x05, 0x0B,
        ]);
        module(&[1, 0x60, 3, 0x7F, 0x7F, 0x7F, 1, 0x7C], Some(&[1, 0x00, 2]), "sum_arr", &body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox() -> WasmSandbox {
        let mut sb = WasmSandbox::default();
        sb.register_module("tax", &samples::tax_calculator()).unwrap();
        sb.register_module("loop", &samples::infinite_loop()).unwrap();
        sb.register_module("oob", &samples::oob_memory_read()).unwrap();
        sb.register_module("mem", &samples::memory_sum_demo()).unwrap();
        sb.register_module("dec", &samples::decimal_scaled_add()).unwrap();
        sb.register_module("fee", &samples::decimal_fee_calculator()).unwrap();
        sb
    }

    #[test]
    fn runs_and_contains() {
        let sb = sandbox();
        let r = sb.call("tax", "calc_tax", &[Value::num(1000.0), Value::num(0.1)], WasmAbi::Float64, 0);
        assert!(r.ok && (r.value - 100.0).abs() < 1e-12 && r.fuel_used > 0, "{r:?}");
        assert_eq!(sb.call("mem", "MEM_ADD", &[Value::num(2.0), Value::num(3.0)], WasmAbi::Float64, 0).value, 6.5);
        let spin = sb.call("loop", "spin", &[], WasmAbi::Float64, 0);
        assert!(!spin.ok && spin.limit_exceeded && spin.error.contains("fuel exhausted"));
        assert_eq!(spin.to_value().display(), "#WASM_LIMIT!");
        let oob = sb.call("oob", "read_oob", &[], WasmAbi::Float64, 0);
        assert_eq!((oob.ok, oob.limit_exceeded, oob.error.as_str()), (false, false, "WASM memory out-of-bounds read trap"));
        assert_eq!(oob.to_value().display(), "#WASM!");
        let mut sb2 = WasmSandbox::default();
        assert!(sb2.register_module("evil", &samples::with_host_import()).unwrap_err().contains("forbids WASM host imports"));
        assert!(sb2.register_module("junk", b"\0asm\x01\0\0\0\x01\xff\xff\xff\xff\x0f").is_err());
        assert!(sb2.register_module_verified("tax", &samples::tax_calculator(), "00").unwrap_err().contains("SHA-256 mismatch"));
    }

    #[test]
    fn decimal_abi_is_exact() {
        let mut sb = sandbox();
        sb.register_udf("dec_add", "dec", "dec_add", WasmAbi::Decimal128Scaled, "").unwrap();
        sb.register_udf("fee", "fee", "DEC_FEE", WasmAbi::Decimal128Scaled, "basis points").unwrap();
        assert!(sb.register_udf("bad", "tax", "calc_tax", WasmAbi::Decimal128Scaled, "").unwrap_err().contains("i64"));
        let d = |s: &str| Value::dec(Decimal128::parse(s).unwrap());
        assert_eq!(sb.formula_call("", "DEC_ADD", &[d("0.1"), d("0.2")]).display(), "0.3");
        assert_eq!(sb.formula_call("", "fee", &[d("1234567.89"), d("0.0025")]).display(), "3086.419725");
        assert_eq!(sb.formula_call("tax", "calc_tax", &[Value::num(10.0), Value::num(0.5)]).display(), "5");
        assert!(sb.unregister_module("fee"));
        assert!(sb.udf("FEE").is_none());
    }

    #[test]
    fn formulas_call_the_sandbox() {
        let mut wb = crate::Workbook::new();
        wb.wasm = sandbox();
        wb.wasm.register_udf("TAX", "tax", "calc_tax", WasmAbi::Float64, "").unwrap();
        for (a, t) in [
            ("A1", "200"),
            ("B1", "=WASM(\"tax\",\"calc_tax\",A1,0.1)"),
            ("C1", "=WASM.TAX(A1,0.5)"),
            ("D1", "=WASM.LOOP.SPIN()"),
            ("E1", "=WASM.NOPE(1)"),
            ("F1", "=WASM(1,2)"),
        ] {
            wb.set_a1("Sheet1", a, t).unwrap();
        }
        wb.recalc();
        let v = |a: &str| wb.value_a1("Sheet1", a).display();
        assert_eq!((v("B1"), v("C1"), v("D1"), v("E1"), v("F1")), ("20".into(), "100".into(), "#WASM_LIMIT!".into(), "#WASM!".into(), "#TYPE!".into()));
    }

    #[test]
    fn array_abi_passes_and_returns_matrices() {
        let mut sb = WasmSandbox::default();
        sb.register_module("scale", &samples::array_scale_two()).unwrap();
        sb.register_module("sum", &samples::array_sum()).unwrap();
        let mat = Value::array(Array::new(2, 3, vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0].into_iter().map(Value::num).collect()));
        let r = sb.call("scale", "scale2", std::slice::from_ref(&mat), WasmAbi::ArrayF64, 0);
        assert!(r.ok, "{:?}", r.error);
        let arr = r.array.as_ref().expect("2x3 array result");
        assert_eq!((arr.rows, arr.cols), (2, 3));
        assert_eq!(arr.at(0, 0).display(), "2");
        assert_eq!(arr.at(1, 2).display(), "12");
        let s = sb.call("sum", "sum_arr", &[mat], WasmAbi::ArrayF64, 0);
        assert!(s.ok && (s.value - 21.0).abs() < 1e-12, "{s:?}");
    }
}
