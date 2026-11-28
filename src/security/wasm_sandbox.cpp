#include "security/wasm_sandbox.hpp"
#include "security/crypto.hpp"

#include <algorithm>
#include <cctype>
#include <cmath>
#include <cstring>
#include <limits>
#include <variant>

namespace aegis::security {

namespace {

// LEB128 & Binary Reader Helpers
struct BinReader {
    std::span<const uint8_t> data;
    size_t pos = 0;

    bool eof() const noexcept { return pos >= data.size(); }

    bool read_u8(uint8_t& out) noexcept {
        if (pos >= data.size()) return false;
        out = data[pos++];
        return true;
    }

    bool read_u32_leb(uint32_t& out) noexcept {
        out = 0;
        uint32_t shift = 0;
        for (int i = 0; i < 5; ++i) {
            uint8_t b = 0;
            if (!read_u8(b)) return false;
            out |= static_cast<uint32_t>(b & 0x7F) << shift;
            if ((b & 0x80) == 0) return true;
            shift += 7;
        }
        return false;
    }

    bool read_i32_leb(int32_t& out) noexcept {
        int32_t res = 0;
        uint32_t shift = 0;
        uint8_t b = 0;
        for (int i = 0; i < 5; ++i) {
            if (!read_u8(b)) return false;
            res |= static_cast<int32_t>(b & 0x7F) << shift;
            shift += 7;
            if ((b & 0x80) == 0) {
                if (shift < 32 && (b & 0x40)) {
                    res |= (~0U << shift);
                }
                out = res;
                return true;
            }
        }
        return false;
    }

    bool read_i64_leb(int64_t& out) noexcept {
        int64_t res = 0;
        uint32_t shift = 0;
        uint8_t b = 0;
        for (int i = 0; i < 10; ++i) {
            if (!read_u8(b)) return false;
            res |= static_cast<int64_t>(b & 0x7F) << shift;
            shift += 7;
            if ((b & 0x80) == 0) {
                if (shift < 64 && (b & 0x40)) {
                    res |= (~0ULL << shift);
                }
                out = res;
                return true;
            }
        }
        return false;
    }

    bool read_f64(double& out) noexcept {
        if (pos + 8 > data.size()) return false;
        uint64_t bits = 0;
        for (int i = 0; i < 8; ++i) {
            bits |= static_cast<uint64_t>(data[pos + i]) << (i * 8);
        }
        pos += 8;
        std::memcpy(&out, &bits, sizeof(double));
        return true;
    }

    bool read_string(std::string& out) {
        uint32_t len = 0;
        if (!read_u32_leb(len) || pos + len > data.size()) return false;
        out.assign(reinterpret_cast<const char*>(data.data() + pos), len);
        pos += len;
        return true;
    }
};

constexpr uint8_t VAL_I32 = 0x7F;
constexpr uint8_t VAL_I64 = 0x7E;
constexpr uint8_t VAL_F64 = 0x7C;

struct WasmVal {
    uint8_t type = VAL_F64;
    union {
        int32_t i32;
        int64_t i64;
        double f64;
    } v{.f64 = 0.0};

    static WasmVal make_i32(int32_t x) { WasmVal w; w.type = VAL_I32; w.v.i32 = x; return w; }
    static WasmVal make_i64(int64_t x) { WasmVal w; w.type = VAL_I64; w.v.i64 = x; return w; }
    static WasmVal make_f64(double x) { WasmVal w; w.type = VAL_F64; w.v.f64 = x; return w; }
};

struct LabelFrame {
    enum class Kind { Block, Loop, If };
    Kind kind = Kind::Block;
    size_t start_pc = 0;
    size_t end_pc = 0;
    size_t else_pc = 0; // for If
    size_t stack_base = 0;
};

// Pre-scan block/loop/if/else/end matching jump targets inside a function body
bool build_jump_table(
    std::span<const uint8_t> code,
    std::map<size_t, size_t>& out_end_map,
    std::map<size_t, size_t>& out_else_map) {
    struct OpenCtrl { uint8_t op; size_t pc; size_t else_pc; };
    std::vector<OpenCtrl> ctrl_stack;
    BinReader br{code, 0};

    while (!br.eof()) {
        size_t pc = br.pos;
        uint8_t op = 0;
        if (!br.read_u8(op)) return false;
        switch (op) {
            case 0x02: // block
            case 0x03: // loop
            case 0x04: { // if
                uint8_t bt = 0;
                if (!br.read_u8(bt)) return false;
                ctrl_stack.push_back({op, pc, 0});
                break;
            }
            case 0x05: { // else
                if (ctrl_stack.empty() || ctrl_stack.back().op != 0x04) return false;
                ctrl_stack.back().else_pc = pc;
                out_else_map[ctrl_stack.back().pc] = pc;
                break;
            }
            case 0x0B: { // end
                if (!ctrl_stack.empty()) {
                    out_end_map[ctrl_stack.back().pc] = pc;
                    ctrl_stack.pop_back();
                }
                break;
            }
            case 0x0C: // br
            case 0x0D: // br_if
            case 0x10: // call
            case 0x20: // local.get
            case 0x21: // local.set
            case 0x22: // local.tee
            case 0x3F: { // memory.size
                uint32_t imm = 0;
                if (!br.read_u32_leb(imm)) return false;
                break;
            }
            case 0x28: // i32.load
            case 0x29: // i64.load
            case 0x2B: // f64.load
            case 0x36: // i32.store
            case 0x37: // i64.store
            case 0x39: { // f64.store
                uint32_t align = 0, offset = 0;
                if (!br.read_u32_leb(align) || !br.read_u32_leb(offset)) return false;
                break;
            }
            case 0x41: { int32_t v = 0; if (!br.read_i32_leb(v)) return false; break; }
            case 0x42: { int64_t v = 0; if (!br.read_i64_leb(v)) return false; break; }
            case 0x44: { double v = 0; if (!br.read_f64(v)) return false; break; }
            default:
                break;
        }
    }
    return ctrl_stack.empty();
}

} // namespace

bool WasmSandbox::register_module(const std::string& name, std::span<const uint8_t> wasm_binary, std::string& out_error) {
    if (wasm_binary.size() < 8) {
        out_error = "Invalid WASM binary: too short";
        return false;
    }
    if (wasm_binary[0] != 0x00 || wasm_binary[1] != 0x61 || wasm_binary[2] != 0x73 || wasm_binary[3] != 0x6D) {
        out_error = "Invalid WASM magic header (expected \\0asm)";
        return false;
    }
    if (wasm_binary[4] != 1 || wasm_binary[5] != 0 || wasm_binary[6] != 0 || wasm_binary[7] != 0) {
        out_error = "Unsupported WASM version (expected 1)";
        return false;
    }

    WasmModule mod;
    mod.name = name;
    BinReader br{wasm_binary, 8};
    out_error = "Malformed WASM module"; // replaced by a specific reason below; cleared on success
    bool code_seen = false;
    // Every declared element occupies at least one byte, so a count larger than the bytes left in its
    // section is a lie: refuse it before it reaches resize() (a 5-byte LEB128 could ask for 4 billion)
    auto plausible = [](const BinReader& r, uint32_t count) { return count <= r.data.size() - r.pos; };

    while (!br.eof()) {
        uint8_t sec_id = 0;
        if (!br.read_u8(sec_id)) break;
        uint32_t sec_size = 0;
        if (!br.read_u32_leb(sec_size) || br.pos + sec_size > wasm_binary.size()) {
            out_error = "Truncated WASM section";
            return false;
        }
        BinReader sec{wasm_binary.subspan(br.pos, sec_size), 0};
        br.pos += sec_size;

        switch (sec_id) {
            case 1: { // Type section
                uint32_t count = 0;
                if (!sec.read_u32_leb(count)) { out_error = "Bad Type section"; return false; }
                for (uint32_t i = 0; i < count; ++i) {
                    uint8_t form = 0;
                    if (!sec.read_u8(form) || form != 0x60) { out_error = "Expected func type 0x60"; return false; }
                    WasmModule::FuncType ft;
                    uint32_t np = 0, nr = 0;
                    if (!sec.read_u32_leb(np) || !plausible(sec, np)) { out_error = "Bad Type section"; return false; }
                    ft.params.resize(np);
                    for (uint32_t p = 0; p < np; ++p) if (!sec.read_u8(ft.params[p])) return false;
                    if (!sec.read_u32_leb(nr) || !plausible(sec, nr)) { out_error = "Bad Type section"; return false; }
                    ft.results.resize(nr);
                    for (uint32_t r = 0; r < nr; ++r) if (!sec.read_u8(ft.results[r])) return false;
                    mod.types.push_back(std::move(ft));
                }
                break;
            }
            case 2: { // Import section
                uint32_t count = 0;
                if (sec.read_u32_leb(count) && count > 0 && policy_.forbid_imports) {
                    out_error = "Security policy forbids WASM host imports (zero filesystem/network/OS capability)";
                    return false;
                }
                break;
            }
            case 3: { // Function section
                uint32_t count = 0;
                if (!sec.read_u32_leb(count) || !plausible(sec, count)) { out_error = "Bad Function section"; return false; }
                mod.funcs.resize(count);
                for (uint32_t i = 0; i < count; ++i) {
                    if (!sec.read_u32_leb(mod.funcs[i].type_idx) || mod.funcs[i].type_idx >= mod.types.size()) {
                        out_error = "Invalid function type index";
                        return false;
                    }
                }
                break;
            }
            case 5: { // Memory section
                uint32_t count = 0;
                if (!sec.read_u32_leb(count) || count > 1) { out_error = "Invalid memory count"; return false; }
                if (count == 1) {
                    uint8_t flags = 0;
                    uint32_t min_p = 0, max_p = policy_.max_memory_pages;
                    if (!sec.read_u8(flags) || !sec.read_u32_leb(min_p)) return false;
                    if (flags & 1) {
                        if (!sec.read_u32_leb(max_p)) return false;
                    }
                    if (min_p > policy_.max_memory_pages) {
                        out_error = "WASM memory exceeds sandbox page limit";
                        return false;
                    }
                    mod.initial_pages = min_p;
                    mod.max_pages = std::min(max_p, policy_.max_memory_pages);
                }
                break;
            }
            case 7: { // Export section
                uint32_t count = 0;
                if (!sec.read_u32_leb(count)) { out_error = "Bad Export section"; return false; }
                for (uint32_t i = 0; i < count; ++i) {
                    std::string ename;
                    uint8_t kind = 0;
                    uint32_t idx = 0;
                    if (!sec.read_string(ename) || !sec.read_u8(kind) || !sec.read_u32_leb(idx)) {
                        out_error = "Bad export entry";
                        return false;
                    }
                    if (kind == 0x00) { // function export
                        mod.exported_funcs[std::move(ename)] = idx;
                    }
                }
                break;
            }
            case 10: { // Code section
                uint32_t count = 0;
                if (!sec.read_u32_leb(count) || count != mod.funcs.size()) {
                    out_error = "Code section function count mismatch";
                    return false;
                }
                code_seen = true;
                for (uint32_t i = 0; i < count; ++i) {
                    uint32_t body_size = 0;
                    if (!sec.read_u32_leb(body_size) || sec.pos + body_size > sec.data.size()) {
                        out_error = "Truncated WASM function body";
                        return false;
                    }
                    BinReader body{sec.data.subspan(sec.pos, body_size), 0};
                    sec.pos += body_size;

                    uint32_t local_groups = 0;
                    if (!body.read_u32_leb(local_groups)) return false;
                    for (uint32_t g = 0; g < local_groups; ++g) {
                        uint32_t cnt = 0;
                        uint8_t vt = 0;
                        if (!body.read_u32_leb(cnt) || !body.read_u8(vt)) return false;
                        if (cnt > 256 || mod.funcs[i].locals.size() + cnt > 1024) { out_error = "Too many locals"; return false; }
                        for (uint32_t k = 0; k < cnt; ++k) mod.funcs[i].locals.push_back(vt);
                    }
                    mod.funcs[i].code.assign(body.data.begin() + body.pos, body.data.end());
                }
                break;
            }
            default:
                break; // Ignore custom/empty sections safely
        }
    }
    if (!mod.funcs.empty() && !code_seen) {
        out_error = "WASM module declares functions without a Code section";
        return false;
    }

    mod.raw_binary.assign(wasm_binary.begin(), wasm_binary.end());
    mod.sha256_hex = sha256_hex(wasm_binary);
    out_error.clear();
    modules_[name] = std::move(mod);
    return true;
}

bool WasmSandbox::register_module_verified(
    const std::string& name,
    std::span<const uint8_t> wasm_binary,
    std::string_view expected_sha256_hex,
    std::string& out_error) {
    const std::string actual = sha256_hex(wasm_binary);
    if (ascii_lower(expected_sha256_hex) != ascii_lower(actual)) {
        out_error = "WASM SHA-256 mismatch for module '" + name +
                    "' (expected " + std::string(expected_sha256_hex) +
                    ", got " + actual + ")";
        return false;
    }
    return register_module(name, wasm_binary, out_error);
}

bool WasmSandbox::unregister_module(const std::string& name) {
    auto it = modules_.find(name);
    if (it == modules_.end()) return false;
    modules_.erase(it);
    for (auto uit = udfs_.begin(); uit != udfs_.end();) {
        if (uit->second.module_name == name) uit = udfs_.erase(uit);
        else ++uit;
    }
    return true;
}

bool WasmSandbox::has_module(std::string_view name) const {
    return modules_.find(std::string(name)) != modules_.end();
}

const WasmModule* WasmSandbox::get_module(std::string_view name) const {
    auto it = modules_.find(std::string(name));
    if (it != modules_.end()) return &it->second;
    const std::string target = ascii_upper(name);
    for (const auto& [k, m] : modules_) {
        if (ascii_upper(k) == target) return &m;
    }
    return nullptr;
}

std::vector<std::string> WasmSandbox::list_modules() const {
    std::vector<std::string> out;
    out.reserve(modules_.size());
    for (const auto& [k, _] : modules_) out.push_back(k);
    return out;
}

std::string WasmSandbox::module_sha256(std::string_view name) const {
    const WasmModule* m = get_module(name);
    return m ? m->sha256_hex : std::string{};
}

bool WasmSandbox::register_udf(
    std::string_view udf_name,
    const std::string& module_name,
    const std::string& export_func,
    WasmAbi abi,
    std::string& out_error,
    std::string description) {
    std::string canonical = ascii_upper(trim_sv(udf_name));
    if (canonical.empty()) {
        out_error = "WASM UDF name cannot be empty";
        return false;
    }
    for (char ch : canonical) {
        unsigned char c = static_cast<unsigned char>(ch);
        if (!(std::isalnum(c) || ch == '_' || ch == '.')) {
            out_error = "Invalid character in WASM UDF name: " + canonical;
            return false;
        }
    }
    const WasmModule* mod = get_module(module_name);
    if (!mod) {
        out_error = "WASM module not found: " + module_name;
        return false;
    }
    auto fit = mod->exported_funcs.find(export_func);
    std::string resolved_export = export_func;
    if (fit == mod->exported_funcs.end()) {
        const std::string target = ascii_upper(export_func);
        for (const auto& [ek, idx] : mod->exported_funcs) {
            if (ascii_upper(ek) == target) {
                resolved_export = ek;
                fit = mod->exported_funcs.find(ek);
                break;
            }
        }
    }
    if (fit == mod->exported_funcs.end() || fit->second >= mod->funcs.size()) {
        out_error = "WASM exported function not found: " + export_func;
        return false;
    }
    if (abi == WasmAbi::Decimal128Scaled) {
        const auto& ftype = mod->types[mod->funcs[fit->second].type_idx];
        for (uint8_t pt : ftype.params) {
            if (pt != VAL_I64) {
                out_error = "Decimal128Scaled ABI requires all WASM parameters to be i64 (10^9 scaled)";
                return false;
            }
        }
        if (!ftype.results.empty() && ftype.results[0] != VAL_I64) {
            out_error = "Decimal128Scaled ABI requires WASM return value to be i64 (10^9 scaled)";
            return false;
        }
    }

    WasmUdfInfo info;
    info.udf_name = canonical;
    info.module_name = mod->name;
    info.export_func = resolved_export;
    info.abi = abi;
    info.description = std::move(description);
    udfs_[canonical] = std::move(info);
    out_error.clear();
    return true;
}

bool WasmSandbox::unregister_udf(std::string_view udf_name) {
    return udfs_.erase(ascii_upper(trim_sv(udf_name))) > 0;
}

const WasmUdfInfo* WasmSandbox::find_udf(std::string_view udf_name) const {
    auto it = udfs_.find(ascii_upper(trim_sv(udf_name)));
    return it == udfs_.end() ? nullptr : &it->second;
}

std::vector<WasmUdfInfo> WasmSandbox::list_udfs() const {
    std::vector<WasmUdfInfo> out;
    out.reserve(udfs_.size());
    for (const auto& [_, u] : udfs_) out.push_back(u);
    return out;
}

void WasmSandbox::clear() {
    modules_.clear();
    udfs_.clear();
}

namespace {

bool decimal128_to_scaled_i64(const Decimal128& d, int64_t& out) noexcept {
    if (d.hi != 0) return false;
    if (!d.neg) {
        if (d.lo > static_cast<uint64_t>(std::numeric_limits<int64_t>::max())) return false;
        out = static_cast<int64_t>(d.lo);
        return true;
    }
    if (d.lo == (1ULL << 63)) {
        out = std::numeric_limits<int64_t>::min();
        return true;
    }
    if (d.lo > static_cast<uint64_t>(std::numeric_limits<int64_t>::max())) return false;
    out = -static_cast<int64_t>(d.lo);
    return true;
}

Decimal128 scaled_i64_to_decimal128(int64_t v) noexcept {
    bool neg = v < 0;
    uint64_t mag = neg ? (0ULL - static_cast<uint64_t>(v)) : static_cast<uint64_t>(v);
    return Decimal128{mag, 0, neg};
}

} // namespace

WasmResult WasmSandbox::call(
    std::string_view module_name,
    std::string_view func_name,
    const std::vector<double>& args,
    uint64_t fuel_override) const {
    std::vector<CellValue> vals;
    vals.reserve(args.size());
    for (double d : args) vals.push_back(CellValue::from_double(d));
    return call_values(module_name, func_name, vals, WasmAbi::Float64, fuel_override);
}

WasmResult WasmSandbox::call_udf(
    std::string_view udf_name,
    const std::vector<CellValue>& args,
    uint64_t fuel_override) const {
    const WasmUdfInfo* info = find_udf(udf_name);
    if (!info) {
        WasmResult res;
        res.error = "Registered WASM UDF not found: " + std::string(udf_name);
        return res;
    }
    return call_values(info->module_name, info->export_func, args, info->abi, fuel_override);
}

WasmResult WasmSandbox::call_values(
    std::string_view module_name,
    std::string_view func_name,
    const std::vector<CellValue>& args,
    WasmAbi abi,
    uint64_t fuel_override) const {
    WasmResult res;
    const WasmModule* mod_ptr = get_module(module_name);
    if (!mod_ptr) {
        res.error = "WASM module not found: " + std::string(module_name);
        return res;
    }
    const WasmModule& mod = *mod_ptr;
    auto fit = mod.exported_funcs.find(std::string(func_name));
    if (fit == mod.exported_funcs.end()) {
        const std::string target = ascii_upper(func_name);
        for (auto it = mod.exported_funcs.begin(); it != mod.exported_funcs.end(); ++it) {
            if (ascii_upper(it->first) == target) {
                fit = it;
                break;
            }
        }
    }
    if (fit == mod.exported_funcs.end() || fit->second >= mod.funcs.size()) {
        res.error = "WASM exported function not found: " + std::string(func_name);
        return res;
    }

    const uint64_t fuel_max = (fuel_override > 0) ? fuel_override : policy_.default_fuel_limit;
    uint64_t fuel_left = fuel_max;
    bool limit_hit = false;
    if (mod.initial_pages > policy_.max_memory_pages) {
        res.error = "WASM memory exceeds sandbox page limit";
        res.limit_exceeded = true;
        return res;
    }
    std::vector<uint8_t> memory(static_cast<size_t>(mod.initial_pages) * 65536ULL, 0);
    std::vector<WasmVal> vstack;
    vstack.reserve(64);

    auto pop_val = [&](WasmVal& out) -> bool {
        if (vstack.empty()) return false;
        out = vstack.back();
        vstack.pop_back();
        return true;
    };
    // A push onto a full stack must trap: silently dropping the value would let the program keep
    // running on a corrupted stack. The flag is checked before every instruction.
    bool stack_overflow = false;
    auto push_val = [&](WasmVal w) -> bool {
        if (vstack.size() >= policy_.max_value_stack) {
            stack_overflow = true;
            limit_hit = true;
            return false;
        }
        vstack.push_back(w);
        return true;
    };

    std::function<bool(uint32_t, std::vector<WasmVal>, uint32_t, std::string&)> exec_func;
    exec_func = [&](uint32_t fidx, std::vector<WasmVal> call_args, uint32_t depth, std::string& trap_err) -> bool {
        if (depth >= policy_.max_call_depth) {
            limit_hit = true;
            trap_err = "WASM call depth limit exceeded";
            return false;
        }
        const auto& fn = mod.funcs[fidx];
        const auto& ftype = mod.types[fn.type_idx];
        if (call_args.size() != ftype.params.size()) {
            trap_err = "WASM argument count mismatch";
            return false;
        }

        std::vector<WasmVal> locals = std::move(call_args);
        for (uint8_t lt : fn.locals) {
            WasmVal z{};
            z.type = lt;
            locals.push_back(z);
        }

        std::map<size_t, size_t> end_map, else_map;
        if (!build_jump_table(fn.code, end_map, else_map)) {
            trap_err = "Malformed WASM control flow";
            return false;
        }

        std::vector<LabelFrame> labels;
        labels.push_back({LabelFrame::Kind::Block, 0, fn.code.size() - 1, 0, vstack.size()});

        BinReader br{fn.code, 0};
        while (!br.eof()) {
            if (stack_overflow) {
                limit_hit = true;
                trap_err = "WASM value stack overflow";
                return false;
            }
            if (fuel_left == 0) {
                limit_hit = true;
                trap_err = "WASM fuel exhausted (infinite loop / timeout prevented)";
                return false;
            }
            --fuel_left;

            size_t pc = br.pos;
            uint8_t op = 0;
            if (!br.read_u8(op)) { trap_err = "Unexpected EOF in WASM code"; return false; }

            auto branch_to = [&](uint32_t rel_depth) -> bool {
                if (rel_depth >= labels.size()) { trap_err = "Invalid branch depth"; return false; }
                size_t target_idx = labels.size() - 1 - rel_depth;
                LabelFrame lf = labels[target_idx];
                if (lf.kind == LabelFrame::Kind::Loop) {
                    labels.resize(target_idx + 1);
                    br.pos = lf.start_pc;
                } else {
                    labels.resize(target_idx);
                    br.pos = lf.end_pc + 1;
                }
                return true;
            };

            switch (op) {
                case 0x00: trap_err = "WASM unreachable executed"; return false;
                case 0x01: break; // nop
                case 0x02: { // block
                    uint8_t bt = 0; br.read_u8(bt);
                    labels.push_back({LabelFrame::Kind::Block, br.pos, end_map[pc], 0, vstack.size()});
                    break;
                }
                case 0x03: { // loop
                    uint8_t bt = 0; br.read_u8(bt);
                    labels.push_back({LabelFrame::Kind::Loop, br.pos, end_map[pc], 0, vstack.size()});
                    break;
                }
                case 0x04: { // if
                    uint8_t bt = 0; br.read_u8(bt);
                    WasmVal cond;
                    if (!pop_val(cond)) { trap_err = "Stack underflow on if"; return false; }
                    if (cond.v.i32 != 0) {
                        labels.push_back({LabelFrame::Kind::If, br.pos, end_map[pc], else_map.count(pc) ? else_map[pc] : 0, vstack.size()});
                    } else if (else_map.count(pc)) {
                        labels.push_back({LabelFrame::Kind::If, else_map[pc] + 1, end_map[pc], 0, vstack.size()});
                        br.pos = else_map[pc] + 1;
                    } else {
                        br.pos = end_map[pc] + 1;
                    }
                    break;
                }
                case 0x05: { // else (reached at end of then-branch)
                    if (labels.empty()) { trap_err = "Unexpected else"; return false; }
                    size_t end_target = labels.back().end_pc;
                    labels.pop_back();
                    br.pos = end_target + 1;
                    break;
                }
                case 0x0B: { // end
                    if (labels.size() <= 1) return true;
                    labels.pop_back();
                    break;
                }
                case 0x0C: { // br
                    uint32_t d = 0; br.read_u32_leb(d);
                    if (d == labels.size() - 1) return true;
                    if (!branch_to(d)) return false;
                    break;
                }
                case 0x0D: { // br_if
                    uint32_t d = 0; br.read_u32_leb(d);
                    WasmVal cond;
                    if (!pop_val(cond)) { trap_err = "Stack underflow on br_if"; return false; }
                    if (cond.v.i32 != 0) {
                        if (d == labels.size() - 1) return true;
                        if (!branch_to(d)) return false;
                    }
                    break;
                }
                case 0x0F: return true; // return
                case 0x10: { // call
                    uint32_t callee = 0; br.read_u32_leb(callee);
                    if (callee >= mod.funcs.size()) { trap_err = "Invalid callee"; return false; }
                    size_t np = mod.types[mod.funcs[callee].type_idx].params.size();
                    std::vector<WasmVal> cargs(np);
                    for (int k = static_cast<int>(np) - 1; k >= 0; --k) {
                        if (!pop_val(cargs[static_cast<size_t>(k)])) { trap_err = "Stack underflow on call"; return false; }
                    }
                    if (!exec_func(callee, std::move(cargs), depth + 1, trap_err)) return false;
                    break;
                }
                case 0x1A: { WasmVal tmp; if (!pop_val(tmp)) { trap_err = "Underflow"; return false; } break; } // drop
                case 0x20: { uint32_t idx = 0; br.read_u32_leb(idx); if (idx >= locals.size() || !push_val(locals[idx])) { trap_err = "local.get fault"; return false; } break; }
                case 0x21: { uint32_t idx = 0; br.read_u32_leb(idx); WasmVal v; if (idx >= locals.size() || !pop_val(v)) { trap_err = "local.set fault"; return false; } locals[idx] = v; break; }
                case 0x22: { uint32_t idx = 0; br.read_u32_leb(idx); if (idx >= locals.size() || vstack.empty()) { trap_err = "local.tee fault"; return false; } locals[idx] = vstack.back(); break; }

                // Bounds-checked memory load/store
                case 0x28: case 0x29: case 0x2B: {
                    uint32_t align = 0, off = 0;
                    br.read_u32_leb(align); br.read_u32_leb(off);
                    WasmVal addr;
                    if (!pop_val(addr)) { trap_err = "Stack underflow on load"; return false; }
                    uint64_t eff = static_cast<uint64_t>(static_cast<uint32_t>(addr.v.i32)) + off;
                    size_t sz = (op == 0x28) ? 4 : 8;
                    if (eff + sz > memory.size()) {
                        trap_err = "WASM memory out-of-bounds read trap";
                        return false;
                    }
                    if (op == 0x28) {
                        int32_t x = 0; std::memcpy(&x, memory.data() + eff, 4); push_val(WasmVal::make_i32(x));
                    } else if (op == 0x29) {
                        int64_t x = 0; std::memcpy(&x, memory.data() + eff, 8); push_val(WasmVal::make_i64(x));
                    } else {
                        double x = 0.0; std::memcpy(&x, memory.data() + eff, 8); push_val(WasmVal::make_f64(x));
                    }
                    break;
                }
                case 0x36: case 0x37: case 0x39: {
                    uint32_t align = 0, off = 0;
                    br.read_u32_leb(align); br.read_u32_leb(off);
                    WasmVal val, addr;
                    if (!pop_val(val) || !pop_val(addr)) { trap_err = "Stack underflow on store"; return false; }
                    uint64_t eff = static_cast<uint64_t>(static_cast<uint32_t>(addr.v.i32)) + off;
                    size_t sz = (op == 0x36) ? 4 : 8;
                    if (eff + sz > memory.size()) {
                        trap_err = "WASM memory out-of-bounds write trap";
                        return false;
                    }
                    if (op == 0x36) std::memcpy(memory.data() + eff, &val.v.i32, 4);
                    else if (op == 0x37) std::memcpy(memory.data() + eff, &val.v.i64, 8);
                    else std::memcpy(memory.data() + eff, &val.v.f64, 8);
                    break;
                }
                case 0x3F: {
                    uint32_t z = 0; br.read_u32_leb(z);
                    push_val(WasmVal::make_i32(static_cast<int32_t>(memory.size() / 65536)));
                    break;
                }

                // Constants
                case 0x41: { int32_t v = 0; br.read_i32_leb(v); push_val(WasmVal::make_i32(v)); break; }
                case 0x42: { int64_t v = 0; br.read_i64_leb(v); push_val(WasmVal::make_i64(v)); break; }
                case 0x44: { double v = 0.0; br.read_f64(v); push_val(WasmVal::make_f64(v)); break; }

                // i32 comparisons & arithmetic
                case 0x45: { WasmVal a; if (!pop_val(a)) return false; push_val(WasmVal::make_i32(a.v.i32 == 0 ? 1 : 0)); break; }
                case 0x46: case 0x47: case 0x48: case 0x4A: case 0x4C: case 0x4E: {
                    WasmVal b, a; if (!pop_val(b) || !pop_val(a)) return false;
                    bool r = false;
                    if (op == 0x46) r = (a.v.i32 == b.v.i32);
                    else if (op == 0x47) r = (a.v.i32 != b.v.i32);
                    else if (op == 0x48) r = (a.v.i32 < b.v.i32);
                    else if (op == 0x4A) r = (a.v.i32 > b.v.i32);
                    else if (op == 0x4C) r = (a.v.i32 <= b.v.i32);
                    else r = (a.v.i32 >= b.v.i32);
                    push_val(WasmVal::make_i32(r ? 1 : 0));
                    break;
                }
                case 0x6A: { WasmVal b, a; if (!pop_val(b) || !pop_val(a)) return false; push_val(WasmVal::make_i32(static_cast<int32_t>(static_cast<uint32_t>(a.v.i32) + static_cast<uint32_t>(b.v.i32)))); break; }
                case 0x6B: { WasmVal b, a; if (!pop_val(b) || !pop_val(a)) return false; push_val(WasmVal::make_i32(static_cast<int32_t>(static_cast<uint32_t>(a.v.i32) - static_cast<uint32_t>(b.v.i32)))); break; }
                case 0x6C: { WasmVal b, a; if (!pop_val(b) || !pop_val(a)) return false; push_val(WasmVal::make_i32(static_cast<int32_t>(static_cast<uint32_t>(a.v.i32) * static_cast<uint32_t>(b.v.i32)))); break; }
                case 0x6D: { WasmVal b, a; if (!pop_val(b) || !pop_val(a)) return false; if (b.v.i32 == 0 || (a.v.i32 == std::numeric_limits<int32_t>::min() && b.v.i32 == -1)) { trap_err = "i32 div trap"; return false; } push_val(WasmVal::make_i32(a.v.i32 / b.v.i32)); break; }

                // i64 comparisons & arithmetic (used by Decimal128Scaled ABI)
                case 0x50: { WasmVal a; if (!pop_val(a)) return false; push_val(WasmVal::make_i32(a.v.i64 == 0 ? 1 : 0)); break; }
                case 0x51: case 0x52: case 0x53: case 0x55: case 0x57: case 0x59: {
                    WasmVal b, a; if (!pop_val(b) || !pop_val(a)) return false;
                    bool r = false;
                    if (op == 0x51) r = (a.v.i64 == b.v.i64);
                    else if (op == 0x52) r = (a.v.i64 != b.v.i64);
                    else if (op == 0x53) r = (a.v.i64 < b.v.i64);
                    else if (op == 0x55) r = (a.v.i64 > b.v.i64);
                    else if (op == 0x57) r = (a.v.i64 <= b.v.i64);
                    else r = (a.v.i64 >= b.v.i64);
                    push_val(WasmVal::make_i32(r ? 1 : 0));
                    break;
                }
                case 0x7C: { WasmVal b, a; if (!pop_val(b) || !pop_val(a)) return false; push_val(WasmVal::make_i64(static_cast<int64_t>(static_cast<uint64_t>(a.v.i64) + static_cast<uint64_t>(b.v.i64)))); break; }
                case 0x7D: { WasmVal b, a; if (!pop_val(b) || !pop_val(a)) return false; push_val(WasmVal::make_i64(static_cast<int64_t>(static_cast<uint64_t>(a.v.i64) - static_cast<uint64_t>(b.v.i64)))); break; }
                case 0x7E: { WasmVal b, a; if (!pop_val(b) || !pop_val(a)) return false; push_val(WasmVal::make_i64(static_cast<int64_t>(static_cast<uint64_t>(a.v.i64) * static_cast<uint64_t>(b.v.i64)))); break; }
                case 0x7F: { WasmVal b, a; if (!pop_val(b) || !pop_val(a)) return false; if (b.v.i64 == 0 || (a.v.i64 == std::numeric_limits<int64_t>::min() && b.v.i64 == -1)) { trap_err = "i64 div trap"; return false; } push_val(WasmVal::make_i64(a.v.i64 / b.v.i64)); break; }
                case 0x81: { WasmVal b, a; if (!pop_val(b) || !pop_val(a)) return false; if (b.v.i64 == 0) { trap_err = "i64 rem by zero"; return false; } push_val(WasmVal::make_i64((a.v.i64 == std::numeric_limits<int64_t>::min() && b.v.i64 == -1) ? 0 : (a.v.i64 % b.v.i64))); break; }

                // f64 arithmetic & comparisons
                case 0x61: case 0x62: case 0x63: case 0x64: case 0x65: case 0x66: {
                    WasmVal b, a; if (!pop_val(b) || !pop_val(a)) return false;
                    bool r = false;
                    if (op == 0x61) r = (a.v.f64 == b.v.f64);
                    else if (op == 0x62) r = (a.v.f64 != b.v.f64);
                    else if (op == 0x63) r = (a.v.f64 < b.v.f64);
                    else if (op == 0x64) r = (a.v.f64 > b.v.f64);
                    else if (op == 0x65) r = (a.v.f64 <= b.v.f64);
                    else r = (a.v.f64 >= b.v.f64);
                    push_val(WasmVal::make_i32(r ? 1 : 0));
                    break;
                }
                case 0x99: { WasmVal a; if (!pop_val(a)) return false; push_val(WasmVal::make_f64(std::abs(a.v.f64))); break; }
                case 0x9A: { WasmVal a; if (!pop_val(a)) return false; push_val(WasmVal::make_f64(-a.v.f64)); break; }
                case 0x9F: { WasmVal a; if (!pop_val(a)) return false; push_val(WasmVal::make_f64(std::sqrt(a.v.f64))); break; }
                case 0xA0: { WasmVal b, a; if (!pop_val(b) || !pop_val(a)) return false; push_val(WasmVal::make_f64(a.v.f64 + b.v.f64)); break; }
                case 0xA1: { WasmVal b, a; if (!pop_val(b) || !pop_val(a)) return false; push_val(WasmVal::make_f64(a.v.f64 - b.v.f64)); break; }
                case 0xA2: { WasmVal b, a; if (!pop_val(b) || !pop_val(a)) return false; push_val(WasmVal::make_f64(a.v.f64 * b.v.f64)); break; }
                case 0xA3: { WasmVal b, a; if (!pop_val(b) || !pop_val(a)) return false; push_val(WasmVal::make_f64(a.v.f64 / b.v.f64)); break; }

                // Conversions
                case 0xA7: { WasmVal a; if (!pop_val(a)) return false; push_val(WasmVal::make_i32(static_cast<int32_t>(a.v.i64))); break; }
                case 0xAD: { WasmVal a; if (!pop_val(a)) return false; push_val(WasmVal::make_i64(static_cast<int64_t>(a.v.i32))); break; }
                // trunc_f64_s traps on NaN and out-of-range input (WebAssembly 1.0); the C++
                // conversion of such a double would be undefined behaviour
                case 0xB0: {
                    WasmVal a; if (!pop_val(a)) return false;
                    if (!(a.v.f64 >= -9223372036854775808.0 && a.v.f64 < 9223372036854775808.0)) { trap_err = "i64.trunc_f64_s: invalid conversion"; return false; }
                    push_val(WasmVal::make_i64(static_cast<int64_t>(a.v.f64)));
                    break;
                }
                case 0xB7: { WasmVal a; if (!pop_val(a)) return false; push_val(WasmVal::make_f64(static_cast<double>(a.v.i32))); break; }
                case 0xB9: { WasmVal a; if (!pop_val(a)) return false; push_val(WasmVal::make_f64(static_cast<double>(a.v.i64))); break; }
                case 0xAA: {
                    WasmVal a; if (!pop_val(a)) return false;
                    if (!(a.v.f64 > -2147483649.0 && a.v.f64 < 2147483648.0)) { trap_err = "i32.trunc_f64_s: invalid conversion"; return false; }
                    push_val(WasmVal::make_i32(static_cast<int32_t>(a.v.f64)));
                    break;
                }

                default:
                    trap_err = "Unsupported WASM opcode";
                    return false;
            }
        }
        return true;
    };

    const auto& ftype = mod.types[mod.funcs[fit->second].type_idx];
    if (args.size() != ftype.params.size()) {
        res.error = "WASM function parameter count mismatch";
        return res;
    }

    std::vector<WasmVal> init_args;
    init_args.reserve(args.size());
    for (size_t i = 0; i < args.size(); ++i) {
        uint8_t pt = ftype.params[i];
        const CellValue& cv = args[i];
        if (abi == WasmAbi::Decimal128Scaled && pt == VAL_I64) {
            std::optional<Decimal128> d = cv.as_decimal();
            if (!d) {
                if (auto dv = cv.as_double()) d = Decimal128::from_double(*dv);
            }
            if (!d) {
                res.error = "WASM Decimal128Scaled argument is not numeric";
                return res;
            }
            int64_t scaled = 0;
            if (!decimal128_to_scaled_i64(*d, scaled)) {
                res.error = "WASM Decimal128Scaled argument overflowed i64 range";
                return res;
            }
            init_args.push_back(WasmVal::make_i64(scaled));
        } else {
            auto dv = cv.as_double();
            if (!dv) {
                res.error = "WASM numeric argument expected";
                return res;
            }
            const bool fits = (pt == VAL_I32) ? (*dv > -2147483649.0 && *dv < 2147483648.0)
                            : (pt == VAL_I64) ? (*dv >= -9223372036854775808.0 && *dv < 9223372036854775808.0)
                                              : true;
            if (!fits) { // NaN or out of range for an integer parameter
                res.error = "WASM integer argument out of range";
                return res;
            }
            if (pt == VAL_I32) init_args.push_back(WasmVal::make_i32(static_cast<int32_t>(*dv)));
            else if (pt == VAL_I64) init_args.push_back(WasmVal::make_i64(static_cast<int64_t>(*dv)));
            else init_args.push_back(WasmVal::make_f64(*dv));
        }
    }

    std::string trap_err;
    bool completed = exec_func(fit->second, std::move(init_args), 0, trap_err);
    if (completed && stack_overflow) { // the final instruction overflowed
        completed = false;
        limit_hit = true;
        trap_err = "WASM value stack overflow";
    }
    if (!completed) {
        res.ok = false;
        res.limit_exceeded = limit_hit;
        // Arithmetic opcodes report an empty operand stack without a message of their own
        res.error = trap_err.empty() ? "WASM value stack underflow" : trap_err;
        res.fuel_used = fuel_max - fuel_left;
        return res;
    }

    res.fuel_used = fuel_max - fuel_left;
    if (ftype.results.empty()) {
        res.ok = true;
        res.value = 0.0;
        if (abi == WasmAbi::Decimal128Scaled) res.decimal_value = Decimal128::from_int64(0);
        return res;
    }
    if (vstack.empty()) {
        res.ok = false;
        res.error = "Missing WASM return value";
        return res;
    }
    WasmVal out = vstack.back();
    res.ok = true;
    if (abi == WasmAbi::Decimal128Scaled && out.type == VAL_I64) {
        Decimal128 dec = scaled_i64_to_decimal128(out.v.i64);
        res.decimal_value = dec;
        res.value = dec.to_double();
    } else if (out.type == VAL_I32) {
        res.value = static_cast<double>(out.v.i32);
    } else if (out.type == VAL_I64) {
        res.value = static_cast<double>(out.v.i64);
    } else {
        res.value = out.v.f64;
    }
    return res;
}

void WasmSandbox::attach_to_workbook(Workbook& wb) const {
    wb.set_wasm_hook([this](std::string_view mod, std::string_view fn, const std::vector<CellValue>& args) -> CellValue {
        WasmResult r;
        if (mod.empty()) {
            r = this->call_udf(fn, args);
        } else {
            std::string dotted = ascii_upper(mod) + "." + ascii_upper(fn);
            if (this->find_udf(dotted) != nullptr) {
                r = this->call_udf(dotted, args);
            } else {
                r = this->call_values(mod, fn, args, WasmAbi::Float64);
            }
        }
        if (!r.ok) {
            return CellValue::from_error(r.limit_exceeded ? ErrorCode::WasmLimit : ErrorCode::WasmTrap);
        }
        if (r.decimal_value.has_value()) {
            return CellValue::from_decimal(*r.decimal_value);
        }
        return CellValue::from_double(r.value);
    });
}

// ============================================================================
// WasmModuleBuilder Helpers (Produces Valid Standard WebAssembly 1.0 Binaries)
// ============================================================================
namespace {

void push_uleb(std::vector<uint8_t>& out, uint32_t v) {
    do {
        uint8_t b = static_cast<uint8_t>(v & 0x7F);
        v >>= 7;
        if (v != 0) b |= 0x80;
        out.push_back(b);
    } while (v != 0);
}

void push_section(std::vector<uint8_t>& out, uint8_t id, const std::vector<uint8_t>& body) {
    out.push_back(id);
    push_uleb(out, static_cast<uint32_t>(body.size()));
    out.insert(out.end(), body.begin(), body.end());
}

void push_str(std::vector<uint8_t>& out, std::string_view s) {
    push_uleb(out, static_cast<uint32_t>(s.size()));
    out.insert(out.end(), s.begin(), s.end());
}

void push_f64(std::vector<uint8_t>& out, double d) {
    uint64_t bits = 0;
    std::memcpy(&bits, &d, sizeof(double));
    for (int i = 0; i < 8; ++i) out.push_back(static_cast<uint8_t>((bits >> (i * 8)) & 0xFF));
}

void push_sleb64(std::vector<uint8_t>& out, int64_t v) {
    bool more = true;
    while (more) {
        uint8_t byte = static_cast<uint8_t>(v & 0x7F);
        v >>= 7;
        bool sign_bit = (byte & 0x40) != 0;
        if ((v == 0 && !sign_bit) || (v == -1 && sign_bit)) {
            more = false;
        } else {
            byte |= 0x80;
        }
        out.push_back(byte);
    }
}

std::vector<uint8_t> wasm_header() {
    return {0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00};
}

} // namespace

std::vector<uint8_t> WasmModuleBuilder::build_tax_calculator() {
    // Function 0: calc_tax(amount: f64, rate: f64) -> f64 { return amount * rate; }
    auto bin = wasm_header();

    // Type section: (f64, f64) -> (f64)
    push_section(bin, 1, {1, 0x60, 2, VAL_F64, VAL_F64, 1, VAL_F64});
    // Function section: func 0 uses type 0
    push_section(bin, 3, {1, 0});
    // Export section: "calc_tax" -> func 0
    std::vector<uint8_t> exp{1};
    push_str(exp, "calc_tax");
    exp.push_back(0x00);
    exp.push_back(0x00);
    push_section(bin, 7, exp);
    // Code section: local.get 0, local.get 1, f64.mul, end
    std::vector<uint8_t> body{0x00, 0x20, 0x00, 0x20, 0x01, 0xA2, 0x0B};
    std::vector<uint8_t> code{1};
    push_uleb(code, static_cast<uint32_t>(body.size()));
    code.insert(code.end(), body.begin(), body.end());
    push_section(bin, 10, code);
    return bin;
}

std::vector<uint8_t> WasmModuleBuilder::build_infinite_loop() {
    // Function 0: spin() -> i32 { loop { br 0 } return 0 }
    auto bin = wasm_header();
    push_section(bin, 1, {1, 0x60, 0, 1, VAL_I32});
    push_section(bin, 3, {1, 0});
    std::vector<uint8_t> exp{1};
    push_str(exp, "spin");
    exp.push_back(0x00);
    exp.push_back(0x00);
    push_section(bin, 7, exp);
    // loop void (0x03 0x40), br 0 (0x0C 0x00), end (0x0B), i32.const 0 (0x41 0x00), end (0x0B)
    std::vector<uint8_t> body{0x00, 0x03, 0x40, 0x0C, 0x00, 0x0B, 0x41, 0x00, 0x0B};
    std::vector<uint8_t> code{1};
    push_uleb(code, static_cast<uint32_t>(body.size()));
    code.insert(code.end(), body.begin(), body.end());
    push_section(bin, 10, code);
    return bin;
}

std::vector<uint8_t> WasmModuleBuilder::build_oob_memory_read() {
    // Function 0: read_oob() -> i32 { i32.const 999999; i32.load align=2 off=0; end }
    auto bin = wasm_header();
    push_section(bin, 1, {1, 0x60, 0, 1, VAL_I32});
    push_section(bin, 3, {1, 0});
    push_section(bin, 5, {1, 0x00, 1}); // 1 page memory (64 KiB)
    std::vector<uint8_t> exp{1};
    push_str(exp, "read_oob");
    exp.push_back(0x00);
    exp.push_back(0x00);
    push_section(bin, 7, exp);

    std::vector<uint8_t> body{0x00, 0x41};
    // signed LEB128 for 131072 (0x20000): 0x80, 0x80, 0x08
    body.push_back(0x80);
    body.push_back(0x80);
    body.push_back(0x08);
    body.push_back(0x28); // i32.load
    body.push_back(0x02); // align
    body.push_back(0x00); // offset
    body.push_back(0x0B); // end
    std::vector<uint8_t> code{1};
    push_uleb(code, static_cast<uint32_t>(body.size()));
    code.insert(code.end(), body.begin(), body.end());
    push_section(bin, 10, code);
    return bin;
}

std::vector<uint8_t> WasmModuleBuilder::build_with_host_import() {
    // Attempts to import "wasi_snapshot_preview1" :: "fd_write" (blocked by Zero-Trust WASM sandbox!)
    auto bin = wasm_header();
    push_section(bin, 1, {1, 0x60, 0, 0});
    std::vector<uint8_t> imp{1};
    push_str(imp, "wasi_snapshot_preview1");
    push_str(imp, "fd_write");
    imp.push_back(0x00);
    imp.push_back(0x00);
    push_section(bin, 2, imp);
    return bin;
}

std::vector<uint8_t> WasmModuleBuilder::build_memory_sum_demo() {
    // Stores f64 a at addr 0, loads it back, adds b + 1.5 -> tests linear memory round-trip safely
    auto bin = wasm_header();
    push_section(bin, 1, {1, 0x60, 2, VAL_F64, VAL_F64, 1, VAL_F64});
    push_section(bin, 3, {1, 0});
    push_section(bin, 5, {1, 0x00, 1});
    std::vector<uint8_t> exp{1};
    push_str(exp, "mem_add");
    exp.push_back(0x00);
    exp.push_back(0x00);
    push_section(bin, 7, exp);

    std::vector<uint8_t> body{0x00};
    // i32.const 0; local.get 0; f64.store align=3 off=0
    body.insert(body.end(), {0x41, 0x00, 0x20, 0x00, 0x39, 0x03, 0x00});
    // i32.const 0; f64.load align=3 off=0; local.get 1; f64.add; f64.const 1.5; f64.add; end
    body.insert(body.end(), {0x41, 0x00, 0x2B, 0x03, 0x00, 0x20, 0x01, 0xA0, 0x44});
    push_f64(body, 1.5);
    body.push_back(0xA0);
    body.push_back(0x0B);

    std::vector<uint8_t> code{1};
    push_uleb(code, static_cast<uint32_t>(body.size()));
    code.insert(code.end(), body.begin(), body.end());
    push_section(bin, 10, code);
    return bin;
}

std::vector<uint8_t> WasmModuleBuilder::build_decimal_scaled_add() {
    // Function 0: dec_add(a: i64, b: i64) -> i64 { return a + b; } (exact 10^9 scaled Decimal128 ABI)
    auto bin = wasm_header();
    push_section(bin, 1, {1, 0x60, 2, VAL_I64, VAL_I64, 1, VAL_I64});
    push_section(bin, 3, {1, 0});
    std::vector<uint8_t> exp{1};
    push_str(exp, "dec_add");
    exp.push_back(0x00);
    exp.push_back(0x00);
    push_section(bin, 7, exp);
    // local.get 0, local.get 1, i64.add (0x7C), end
    std::vector<uint8_t> body{0x00, 0x20, 0x00, 0x20, 0x01, 0x7C, 0x0B};
    std::vector<uint8_t> code{1};
    push_uleb(code, static_cast<uint32_t>(body.size()));
    code.insert(code.end(), body.begin(), body.end());
    push_section(bin, 10, code);
    return bin;
}

std::vector<uint8_t> WasmModuleBuilder::build_decimal_fee_calculator() {
    // Function 0: dec_fee(amount_scaled: i64, rate_scaled: i64) -> i64
    // Computes exact (amount_scaled / 1000) * (rate_scaled / 1000) / 1000 to avoid i64 overflow on large amounts,
    // or direct (amount_scaled * rate_scaled) / 1_000_000_000 for amounts up to ~9,000,000,000.
    // Here we compute: (amount_scaled * (rate_scaled / 1000)) / 1_000_000 (exact for basis-point / 6-decimal rates).
    auto bin = wasm_header();
    push_section(bin, 1, {1, 0x60, 2, VAL_I64, VAL_I64, 1, VAL_I64});
    push_section(bin, 3, {1, 0});
    std::vector<uint8_t> exp{1};
    push_str(exp, "dec_fee");
    exp.push_back(0x00);
    exp.push_back(0x00);
    push_section(bin, 7, exp);

    std::vector<uint8_t> body{0x00};
    // local.get 0
    body.insert(body.end(), {0x20, 0x00});
    // local.get 1; i64.const 1000; i64.div_s
    body.insert(body.end(), {0x20, 0x01, 0x42});
    push_sleb64(body, 1000);
    body.push_back(0x7F);
    // i64.mul
    body.push_back(0x7E);
    // i64.const 1000000; i64.div_s
    body.push_back(0x42);
    push_sleb64(body, 1'000'000);
    body.push_back(0x7F);
    // end
    body.push_back(0x0B);

    std::vector<uint8_t> code{1};
    push_uleb(code, static_cast<uint32_t>(body.size()));
    code.insert(code.end(), body.begin(), body.end());
    push_section(bin, 10, code);
    return bin;
}

} // namespace aegis::security
