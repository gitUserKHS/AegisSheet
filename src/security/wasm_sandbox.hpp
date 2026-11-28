#pragma once

#include "core/workbook.hpp"

#include <cstdint>
#include <map>
#include <optional>
#include <span>
#include <string>
#include <string_view>
#include <vector>

namespace aegis::security {

enum class WasmAbi : uint8_t {
    Float64 = 0,           // Standard f64 parameters & return
    Decimal128Scaled = 1   // Exact Decimal128 fixed-scale (10^9) passed/returned as signed i64
};

[[nodiscard]] inline std::string_view to_string(WasmAbi abi) noexcept {
    return (abi == WasmAbi::Decimal128Scaled) ? "Decimal128Scaled" : "Float64";
}

[[nodiscard]] inline std::optional<WasmAbi> parse_wasm_abi(std::string_view s) noexcept {
    std::string u = ascii_upper(trim_sv(s));
    if (u == "FLOAT64" || u == "F64" || u == "DOUBLE") return WasmAbi::Float64;
    if (u == "DECIMAL128SCALED" || u == "DECIMAL128" || u == "DECIMAL" || u == "I64") return WasmAbi::Decimal128Scaled;
    return std::nullopt;
}

struct WasmPolicy {
    uint64_t default_fuel_limit = 100'000;
    uint32_t max_memory_pages = 16;   // 16 * 64 KiB = 1 MiB cap
    uint32_t max_call_depth = 64;
    size_t max_value_stack = 1024;
    bool forbid_imports = true;       // Zero FS / network / OS access
};

struct WasmResult {
    bool ok = false;
    bool limit_exceeded = false;      // True when fuel, memory, stack, or call-depth cap triggered -> #WASM_LIMIT!
    double value = 0.0;
    std::optional<Decimal128> decimal_value;
    std::string error;
    uint64_t fuel_used = 0;
};

struct WasmUdfInfo {
    std::string udf_name;      // Canonical uppercase UDF name invoked via =WASM.<UDF_NAME>(...)
    std::string module_name;   // Registered module name
    std::string export_func;   // Exported WASM function name inside module
    WasmAbi abi = WasmAbi::Float64;
    std::string description;
};

struct WasmModule {
    struct FuncType {
        std::vector<uint8_t> params;
        std::vector<uint8_t> results;
    };
    struct FuncBody {
        uint32_t type_idx = 0;
        std::vector<uint8_t> locals;
        std::vector<uint8_t> code;
    };

    std::string name;
    std::vector<uint8_t> raw_binary;
    std::string sha256_hex;
    std::vector<FuncType> types;
    std::vector<FuncBody> funcs;
    std::map<std::string, uint32_t> exported_funcs;
    uint32_t initial_pages = 1;
    uint32_t max_pages = 1;
};

// Pure C++20 Fuel-Metered WebAssembly 1.0 Sandbox (replaces insecure VBA/OLE/DDE)
class WasmSandbox {
public:
    explicit WasmSandbox(WasmPolicy policy = {}) : policy_(policy) {}

    [[nodiscard]] const WasmPolicy& policy() const noexcept { return policy_; }
    void set_policy(WasmPolicy policy) noexcept { policy_ = policy; }

    bool register_module(const std::string& name, std::span<const uint8_t> wasm_binary, std::string& out_error);
    bool register_module_verified(
        const std::string& name,
        std::span<const uint8_t> wasm_binary,
        std::string_view expected_sha256_hex,
        std::string& out_error);
    bool unregister_module(const std::string& name);

    [[nodiscard]] bool has_module(std::string_view name) const;
    [[nodiscard]] const WasmModule* get_module(std::string_view name) const;
    [[nodiscard]] std::vector<std::string> list_modules() const;
    [[nodiscard]] std::string module_sha256(std::string_view name) const;

    // Register a named UDF invoked in formulas as =WASM.<udf_name>(arg1, arg2, ...)
    bool register_udf(
        std::string_view udf_name,
        const std::string& module_name,
        const std::string& export_func,
        WasmAbi abi,
        std::string& out_error,
        std::string description = "");
    bool unregister_udf(std::string_view udf_name);
    [[nodiscard]] const WasmUdfInfo* find_udf(std::string_view udf_name) const;
    [[nodiscard]] std::vector<WasmUdfInfo> list_udfs() const;
    void clear();

    [[nodiscard]] WasmResult call(
        std::string_view module_name,
        std::string_view func_name,
        const std::vector<double>& args,
        uint64_t fuel_override = 0) const;

    [[nodiscard]] WasmResult call_values(
        std::string_view module_name,
        std::string_view func_name,
        const std::vector<CellValue>& args,
        WasmAbi abi = WasmAbi::Float64,
        uint64_t fuel_override = 0) const;

    [[nodiscard]] WasmResult call_udf(
        std::string_view udf_name,
        const std::vector<CellValue>& args,
        uint64_t fuel_override = 0) const;

    // Connects =WASM("mod", "func", ...) and =WASM.<UDF>(...) formula calls to this sandbox
    void attach_to_workbook(Workbook& wb) const;

private:
    WasmPolicy policy_;
    std::map<std::string, WasmModule> modules_;
    std::map<std::string, WasmUdfInfo> udfs_; // keyed by canonical uppercase UDF name
};

// Programmatic WebAssembly 1.0 Binary Emitter for built-in UDFs and adversarial tests
class WasmModuleBuilder {
public:
    static std::vector<uint8_t> build_tax_calculator();
    static std::vector<uint8_t> build_infinite_loop();
    static std::vector<uint8_t> build_oob_memory_read();
    static std::vector<uint8_t> build_with_host_import();
    static std::vector<uint8_t> build_memory_sum_demo();
    static std::vector<uint8_t> build_decimal_scaled_add();
    static std::vector<uint8_t> build_decimal_fee_calculator();
};

} // namespace aegis::security
