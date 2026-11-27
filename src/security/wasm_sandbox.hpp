#pragma once

#include "core/workbook.hpp"

#include <cstdint>
#include <map>
#include <span>
#include <string>
#include <string_view>
#include <vector>

namespace aegis::security {

struct WasmPolicy {
    uint64_t default_fuel_limit = 100'000;
    uint32_t max_memory_pages = 16;   // 16 * 64 KiB = 1 MiB cap
    uint32_t max_call_depth = 64;
    size_t max_value_stack = 1024;
    bool forbid_imports = true;       // Zero FS / network / OS access
};

struct WasmResult {
    bool ok = false;
    double value = 0.0;
    std::string error;
    uint64_t fuel_used = 0;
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

    bool register_module(const std::string& name, std::span<const uint8_t> wasm_binary, std::string& out_error);
    [[nodiscard]] bool has_module(std::string_view name) const;

    [[nodiscard]] WasmResult call(
        std::string_view module_name,
        std::string_view func_name,
        const std::vector<double>& args,
        uint64_t fuel_override = 0) const;

    // Connects WASM("mod", "func", args...) formula calls to this sandbox
    void attach_to_workbook(Workbook& wb) const;

private:
    WasmPolicy policy_;
    std::map<std::string, WasmModule> modules_;
};

// Programmatic WebAssembly 1.0 Binary Emitter for built-in UDFs and adversarial tests
class WasmModuleBuilder {
public:
    static std::vector<uint8_t> build_tax_calculator();
    static std::vector<uint8_t> build_infinite_loop();
    static std::vector<uint8_t> build_oob_memory_read();
    static std::vector<uint8_t> build_with_host_import();
    static std::vector<uint8_t> build_memory_sum_demo();
};

} // namespace aegis::security
