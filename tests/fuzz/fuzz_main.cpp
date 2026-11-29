// Deterministic mutation fuzzer for AegisSheet's hand-written parsers and the WASM interpreter.
//
// No third-party fuzzing engine is used: inputs are derived from a seed corpus with a fixed-seed
// PRNG, so a failing run can be reproduced exactly with the same --seed / --iterations. Each input
// must finish without a crash, an escaped C++ exception or a long stall. Build with
// -DAEGIS_ENABLE_ASAN=ON to turn silent memory errors into hard failures.
//
//   aegis_fuzz [--iterations N] [--seed S] [--target name] [--max-ms M]
#include "core/currency.hpp"
#include "core/formula.hpp"
#include "core/regex_lite.hpp"
#include "core/schema_contract.hpp"
#include "core/sql_engine.hpp"
#include "core/tidy_engine.hpp"
#include "core/types.hpp"
#include "core/workbook.hpp"
#include "io/jsonl.hpp"
#include "io/xlsx.hpp"
#include "mcp/aegis_file.hpp"
#include "mcp/json.hpp"
#include "security/crypto.hpp"
#include "security/pii_scanner.hpp"
#include "security/safe_io.hpp"
#include "security/wasm_sandbox.hpp"
#include "fuzz_util.hpp"

#ifdef _WIN32
#ifndef NOMINMAX
#define NOMINMAX
#endif
#include <windows.h>
#endif

#include <cstdlib>
#include <sstream>
#include <algorithm>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <exception>
#include <filesystem>
#include <fstream>
#include <functional>
#include <iostream>
#include <span>
#include <stdexcept>
#include <string>
#include <string_view>
#include <vector>

namespace {

using namespace aegis_fuzz;

// ---------------------------------------------------------------------------
// PRNG and mutators
// ---------------------------------------------------------------------------
struct Rng {
    uint64_t s;
    explicit Rng(uint64_t seed) : s(seed * 0x9E3779B97F4A7C15ULL + 0x2545F4914F6CDD1DULL) {}
    uint64_t next() {
        s ^= s >> 12;
        s ^= s << 25;
        s ^= s >> 27;
        return s * 0x2545F4914F6CDD1DULL;
    }
    size_t below(size_t n) { return n ? static_cast<size_t>(next() % n) : 0; }
    bool chance(int percent) { return below(100) < static_cast<size_t>(percent); }
};

// Tokens that tend to reach deeper parser states than random bytes
const std::vector<std::string> kDictionary = {
    "\"", "'", "\\", "\\u", "\\uD800", "{", "}", "[", "]", ":", ",", "<", ">", "/>", "</", "&", "&amp;", "&#",
    "&#x110000;", "&#xD800;", "<!DOCTYPE", "<!ENTITY", "SYSTEM", "<c r=\"", "<v>", "</v>", "t=\"s\"",
    "<f>", "<f t=\"array\" ref=\"A1:B2\">", "=", "(", ")", "SUM(", "A1:XFD1048576", "$", "!", "#REF!", "1e308",
    "-0", "NaN", "999999999999999999999", "\xC0\x80", "\xED\xA0\x80", "\xF4\x90\x80\x80", "\xFF", "\x00",
    "SELECT", "FROM", "WHERE", "GROUP BY", "ORDER BY", "LIMIT", "*", "'''", "\r\n", "\t"};

void mutate(Bytes& b, Rng& rng, size_t max_size) {
    const int ops = 1 + static_cast<int>(rng.below(4));
    for (int k = 0; k < ops; ++k) {
        switch (rng.below(8)) {
        case 0: // flip a bit
            if (!b.empty()) b[rng.below(b.size())] ^= static_cast<uint8_t>(1u << rng.below(8));
            break;
        case 1: { // interesting byte
            static const uint8_t kVals[] = {0x00, 0x01, 0x7F, 0x80, 0xFF, 0xFE, 0x20, 0x0A, '"', '<', '&', '\\'};
            if (!b.empty()) b[rng.below(b.size())] = kVals[rng.below(sizeof(kVals))];
            break;
        }
        case 2: { // insert random bytes
            const size_t at = rng.below(b.size() + 1), n = 1 + rng.below(8);
            Bytes ins(n);
            for (auto& x : ins) x = static_cast<uint8_t>(rng.next());
            b.insert(b.begin() + static_cast<std::ptrdiff_t>(at), ins.begin(), ins.end());
            break;
        }
        case 3: { // delete a range
            if (b.empty()) break;
            const size_t at = rng.below(b.size()), n = 1 + rng.below(std::min<size_t>(16, b.size() - at));
            b.erase(b.begin() + static_cast<std::ptrdiff_t>(at), b.begin() + static_cast<std::ptrdiff_t>(at + n));
            break;
        }
        case 4: { // duplicate a chunk (grows nesting / repetition)
            if (b.empty()) break;
            const size_t at = rng.below(b.size()), n = 1 + rng.below(std::min<size_t>(64, b.size() - at));
            Bytes chunk(b.begin() + static_cast<std::ptrdiff_t>(at), b.begin() + static_cast<std::ptrdiff_t>(at + n));
            const size_t to = rng.below(b.size() + 1);
            b.insert(b.begin() + static_cast<std::ptrdiff_t>(to), chunk.begin(), chunk.end());
            break;
        }
        case 5: { // dictionary token
            const auto& tok = kDictionary[rng.below(kDictionary.size())];
            const size_t at = rng.below(b.size() + 1);
            b.insert(b.begin() + static_cast<std::ptrdiff_t>(at), tok.begin(), tok.end());
            break;
        }
        case 6: { // overwrite with a little-endian boundary integer (sizes, offsets, LEB128 bytes)
            static const uint32_t kInts[] = {0, 1, 0x7F, 0x80, 0xFF, 0xFFFF, 0x7FFFFFFF, 0x80000000u, 0xFFFFFFFFu};
            if (b.size() < 4) break;
            const uint32_t v = kInts[rng.below(sizeof(kInts) / sizeof(kInts[0]))];
            const size_t at = rng.below(b.size() - 3);
            std::memcpy(b.data() + at, &v, 4);
            break;
        }
        default: // truncate
            if (!b.empty()) b.resize(rng.below(b.size()));
            break;
        }
    }
    if (b.size() > max_size) b.resize(max_size);
}


// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------
// The input being processed, so a hard crash (access violation, stack overflow) still leaves a
// reproducer behind: escaped C++ exceptions are caught normally, SEH faults land in on_crash.
const char* g_target = nullptr;
const Bytes* g_input = nullptr;
uint64_t g_index = 0;

#ifdef _WIN32
LONG WINAPI on_crash(EXCEPTION_POINTERS* ep) {
    if (g_target && g_input) {
        const std::string name = std::string("fuzz-crash-") + g_target + ".bin";
        if (FILE* f = std::fopen(name.c_str(), "wb")) {
            std::fwrite(g_input->data(), 1, g_input->size(), f);
            std::fclose(f);
        }
        std::fprintf(stderr, "  [CRASH] %s #%llu: exception 0x%08lX, input saved to %s (%zu bytes)\n", g_target,
                     static_cast<unsigned long long>(g_index),
                     ep && ep->ExceptionRecord ? static_cast<unsigned long>(ep->ExceptionRecord->ExceptionCode) : 0UL,
                     name.c_str(), g_input->size());
        std::fflush(stderr);
    }
    std::fflush(stdout);
    return EXCEPTION_CONTINUE_SEARCH;
}
#endif

struct Stats {
    uint64_t runs = 0, accepted = 0;
    double slowest_ms = 0;
};

struct Fuzzer {
    uint64_t iterations = 400;
    uint64_t seed = 1;
    double max_ms = 3000;
    std::string only;
    int failures = 0;

    // Runs one input; `fn` returns true when the parser accepted it
    template <class Fn>
    void run(const char* target, uint64_t index, Stats& st, Fn&& fn) {
        const auto t0 = std::chrono::steady_clock::now();
        bool accepted = false;
        try {
            accepted = fn();
        } catch (const std::exception& e) {
            std::cout << "  [FAIL] " << target << " #" << index << ": escaped exception: " << e.what() << "\n";
            ++failures;
        } catch (...) {
            std::cout << "  [FAIL] " << target << " #" << index << ": escaped unknown exception\n";
            ++failures;
        }
        const double ms = std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - t0).count();
        st.slowest_ms = std::max(st.slowest_ms, ms);
        if (ms > max_ms) {
            std::cout << "  [FAIL] " << target << " #" << index << ": took " << ms << " ms (limit " << max_ms << ")\n";
            ++failures;
        }
        ++st.runs;
        if (accepted) ++st.accepted;
    }

    // Mutates each corpus entry `iterations` times in total and feeds the target
    void campaign(const char* target, const std::vector<Bytes>& corpus, size_t max_size,
                  const std::function<bool(const Bytes&)>& fn) {
        if (!only.empty() && only != target) return;
        Rng rng(seed ^ std::hash<std::string_view>{}(target));
        Stats st;
        const auto t0 = std::chrono::steady_clock::now();
        g_target = target;
        for (const auto& c : corpus) { // the seeds themselves
            g_input = &c;
            g_index = st.runs;
            run(target, st.runs, st, [&] { return fn(c); });
        }
        for (uint64_t i = 0; i < iterations; ++i) {
            Bytes input = corpus[rng.below(corpus.size())];
            mutate(input, rng, max_size);
            const int before = failures;
            g_input = &input;
            g_index = i;
            run(target, i, st, [&] { return fn(input); });
            g_input = nullptr;
            if (failures != before) { // keep the reproducer next to the working directory
                const std::string name = std::string("fuzz-failure-") + target + "-" + std::to_string(i) + ".bin";
                std::ofstream(name, std::ios::binary).write(reinterpret_cast<const char*>(input.data()),
                                                            static_cast<std::streamsize>(input.size()));
                std::cout << "         saved " << name << " (" << input.size() << " bytes)\n";
            }
        }
        const double total = std::chrono::duration<double, std::milli>(std::chrono::steady_clock::now() - t0).count();
        std::printf("  %-12s %6llu inputs  %5.1f%% accepted  slowest %7.1f ms  total %8.1f ms\n", target,
                    static_cast<unsigned long long>(st.runs), st.runs ? 100.0 * double(st.accepted) / double(st.runs) : 0.0,
                    st.slowest_ms, total);
        std::fflush(stdout); // CI logs keep finished targets even if a later one crashes
        g_target = nullptr;
    }
};

} // namespace

int main(int argc, char** argv) {
#ifdef _WIN32
    SetUnhandledExceptionFilter(on_crash);
#endif
    Fuzzer f;
    for (int i = 1; i + 1 < argc; i += 2) {
        std::string_view k = argv[i];
        if (k == "--iterations") f.iterations = std::strtoull(argv[i + 1], nullptr, 10);
        else if (k == "--seed") f.seed = std::strtoull(argv[i + 1], nullptr, 10);
        else if (k == "--target") f.only = argv[i + 1];
        else if (k == "--max-ms") f.max_ms = std::strtod(argv[i + 1], nullptr);
    }
    std::cout << "=== AegisSheet fuzz corpus (seed " << f.seed << ", " << f.iterations << " mutations per target) ===\n";

    using namespace aegis;

    // JSON: accepted documents must survive dump -> parse
    f.campaign("json",
               {to_bytes(R"({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"read_range","arguments":{"sheet":"Sales","range":"A1:C3"}}})"),
                to_bytes(R"([1,-2.5e10,true,false,null,"é😀\n",{"a":[[[]]]},"한글"])"),
                to_bytes(R"({"format":"AegisSheet-v1","version":2,"sheets":[{"name":"S","columns":[{"name":"A","values":[[0,"00123"]]}]}]})")},
               1 << 16, [](const Bytes& in) {
                   std::string err;
                   auto v = mcp::JsonValue::parse(to_string(in), err);
                   if (!v) return false;
                   auto again = mcp::JsonValue::parse(v->dump(), err);
                   if (!again || again->dump() != v->dump()) throw std::runtime_error("JSON dump/parse round-trip mismatch");
                   return true;
               });

    // DEFLATE: random streams must be rejected or bounded; real streams must round-trip
    f.campaign("inflate",
               {io::deflate_raw(to_bytes(std::string(4000, 'a') + "variety 0123456789 한글")),
                io::deflate_raw(to_bytes(kSheet)), io::deflate_raw(Bytes{})},
               1 << 16, [](const Bytes& in) {
                   std::string err;
                   auto out = io::inflate_raw(in, 1 << 20, &err);
                   if (!out) return false;
                   auto back = io::inflate_raw(io::deflate_raw(*out), out->size() + 1, &err);
                   if (!back || *back != *out) throw std::runtime_error("deflate/inflate round-trip mismatch");
                   return true;
               });

    // XLSX package bytes (ZIP layer) and the worksheet / shared-string / style XML inside a valid package
    {
        Workbook demo = create_demo_workbook();
        Bytes exported;
        io::export_xlsx(demo, exported);
        f.campaign("xlsx-zip", {make_zip(xlsx_parts(kSheet, kShared, kStyles)), exported}, 1 << 20, [](const Bytes& in) {
            Workbook wb;
            return io::import_xlsx(wb, in).ok;
        });
        auto xml_target = [&](const char* name, int which) {
            f.campaign(name, {to_bytes(which == 0 ? kSheet : which == 1 ? kShared : kStyles)}, 1 << 18, [which](const Bytes& in) {
                const std::string s = to_string(in);
                Workbook wb;
                auto report = io::import_xlsx(wb, make_zip(xlsx_parts(which == 0 ? s : kSheet, which == 1 ? s : kShared,
                                                                      which == 2 ? s : kStyles)));
                if (report.ok) { // whatever was imported must export again
                    Bytes out;
                    if (!io::export_xlsx(wb, out).ok) throw std::runtime_error("re-export failed");
                }
                return report.ok;
            });
        };
        xml_target("xlsx-sheet", 0);
        xml_target("xlsx-strings", 1);
        xml_target("xlsx-styles", 2);
    }

    // CSV import with formula-injection neutralization
    f.campaign("csv",
               {to_bytes("이름,수량,단가\n사과,3,1200\n\"쉼표, 포함\",=1+1,@SUM(A1)\n-2,+3,\"\"\"인용\"\"\"\n"),
                to_bytes("a;b\r\n1;2\r\n")},
               1 << 16, [](const Bytes& in) {
                   Workbook wb = create_blank_workbook();
                   auto r = security::import_csv_safe(wb, "CSV", std::span<const char>(reinterpret_cast<const char*>(in.data()), in.size()));
                   return r.ok;
               });

    // SQL over the demo workbook
    {
        Workbook demo = create_demo_workbook();
        f.campaign("sql",
                   {to_bytes("SELECT * FROM Sales LIMIT 5"),
                    to_bytes("SELECT Region, SUM(Revenue) AS total FROM Sales WHERE Revenue > 100 GROUP BY Region ORDER BY total DESC LIMIT 3"),
                    to_bytes("SELECT COUNT(*), AVG(Qty) FROM Sales WHERE Region = 'Seoul' OR NOT (Qty < 2 AND Region <> 'Busan')"),
                    to_bytes("SELECT Route, Distance FROM Logistics WHERE Speed IS NOT NULL ORDER BY Distance LIMIT 2"),
                    to_bytes("SELECT Name, Salary FROM Employees")},
                   4096, [&demo](const Bytes& in) { return SqlEngine::execute(demo, to_string(in)).ok; });
    }

    // Formulas: compile, then evaluate inside a small workbook
    f.campaign("formula",
               {to_bytes("=SUM(A1:B3)*2-AVERAGE(B1:B3)"), to_bytes("=IF(A1>2,\"big\",VLOOKUP(A2,A1:B3,2,FALSE))"),
                to_bytes("=TEXT(DATE(2026,1,31),\"yyyy-mm-dd\")&LEFT(\"한글abc\",2)"),
                to_bytes("=SORT(UNIQUE(FILTER(A1:A3,B1:B3>1)))"), to_bytes("=SORT(UNIQUE(FILTER(BA1:A3,B1:B3>1)))") /* CI crash reproducer */, to_bytes("=SUMIFS(B:B,A:A,\">=2\")+XLOOKUP(3,A1:A3,B1:B3,\"none\")")},
               2048, [](const Bytes& in) {
                   const std::string text = to_string(in);
                   auto cf = FormulaCompiler::compile(text);
                   Workbook wb = create_blank_workbook();
                   const auto sheet = wb.sheet_names().front();
                   for (uint64_t r = 0; r < 3; ++r) {
                       wb.set_cell(sheet, {r, 0}, std::to_string(r + 1));
                       wb.set_cell(sheet, {r, 1}, std::to_string((r + 1) * 10));
                   }
                   wb.set_cell(sheet, {5, 5}, text.starts_with("=") ? text : "=" + text);
                   (void)wb.get_display_value(sheet, {5, 5});
                   return cf->compile_ok;
               });

    // Small value parsers used on every typed cell
    f.campaign("cell-input",
               {to_bytes("00123"), to_bytes("1-2"), to_bytes("₩1,234,567.89"), to_bytes("12.5 kg"), to_bytes("2026-02-29"),
                to_bytes("3.14 m/s^2"), to_bytes("TRUE"), to_bytes("#N/A"), to_bytes("AB12"), to_bytes("서울,부산~3")},
               256, [](const Bytes& in) {
                   const std::string s = to_string(in);
                   (void)Unit::parse(s);
                   (void)IsoDate::parse(s);
                   (void)CellCoord::from_a1(s);
                   (void)parse_validation_spec(s, {});
                   (void)is_valid_utf8(s);
                   (void)utf8_to_u32(s);
                   return parse_cell_input(s, StrongType::Any, Unit{}).ok;
               });

    // Regex patterns from data contracts: compile, then match the pattern text against itself.
    // The first byte picks the subject length, so long subjects exercise the linear-time VM.
    f.campaign("regex",
               {to_bytes("ORD-\\d{6}"), to_bytes("(a|b)*c+[^x-z]{2,5}"), to_bytes("(?i)^[가-힣]+(시|군)$"),
                to_bytes("(a+)+$"), to_bytes("[\\d\\s.-]{3,}@\\w+\\.(?:com|kr)"), to_bytes("x{0,1000}y?z*")},
               4096, [](const Bytes& in) {
                   const std::string pat = to_string(in);
                   std::string err;
                   auto re = RegexLite::compile(pat, err);
                   if (!re) return false;
                   std::string subject = pat;
                   const size_t reps = in.empty() ? 1 : 1 + in[0] % 64;
                   for (size_t i = 1; i < reps; ++i) subject += pat;
                   (void)re->full_match(subject);
                   (void)re->search(subject);
                   (void)re->search(std::string(512, 'a') + "!");
                   return true;
               });

    // Exchange-rate tables (GUI text form) and the conversions they drive
    f.campaign("fx-table",
               {to_bytes("기준일 2026-01-31\n2026-01-31 USD KRW 1350.25\n2026-01-31 EUR USD 1.08\n# c\n"),
                to_bytes("valuation 2026-02-28\n2026-02-28 JPY KRW 9.1\n2026-02-27 KRW CHF 0.00065\n")},
               1 << 14, [](const Bytes& in) {
                   std::string err;
                   auto t = ExchangeRateTable::parse_text(to_string(in), err);
                   if (!t) return false;
                   for (const char* a : {"USD", "KRW", "EUR", "JPY", "CHF"})
                       for (const char* b : {"KRW", "USD", "EUR"})
                           (void)t->convert(Decimal128::from_string("123456789.123456789"), *parse_currency(a), *parse_currency(b));
                   auto again = ExchangeRateTable::parse_text(t->to_text(), err);
                   if (!again || !(*again == *t)) throw std::runtime_error("exchange-rate text does not round-trip: " + err);
                   return true;
               });

    // Column-contract schema files and the validator they configure
    f.campaign("schema",
               {to_bytes(R"({"sheet":"S","header_rows":1,"columns":[{"name":"id","type":"Text","not_null":true,"unique":true,"regex":"ID-\\d+"},{"name":"amt","type":"Unit","unit":"USD","min":"0","max":100},{"name":"d","type":"Date","min":"2020-01-01"}]})")},
               1 << 15, [](const Bytes& in) {
                   std::string err;
                   auto sf = mcp::parse_schema_contract(to_string(in), err);
                   if (!sf) return false;
                   ContractValidator v(sf->columns);
                   if (!v.ok()) return false;
                   for (const char* row : {"ID-1", "", "ID-1", "x", "2026-01-01", "-1", "1e400"}) {
                       std::vector<std::string_view> fields(sf->columns.size(), row);
                       (void)v.check_row(fields);
                   }
                   return true;
               });

    // WASM: register mutated binaries and call every accepted export under the default policy
    f.campaign("wasm",
               {security::WasmModuleBuilder::build_tax_calculator(), security::WasmModuleBuilder::build_infinite_loop(),
                security::WasmModuleBuilder::build_oob_memory_read(), security::WasmModuleBuilder::build_memory_sum_demo(),
                security::WasmModuleBuilder::build_decimal_scaled_add(), security::WasmModuleBuilder::build_decimal_fee_calculator(),
                wasm_module({0x7F}, {0x7F}, {0x20, 0x00, 0x41, 0x01, 0x6A, 0x0B}),
                wasm_module({}, {0x7F}, {0x02, 0x40, 0x41, 0x05, 0x0D, 0x00, 0x0B, 0x41, 0x07, 0x0B}, 1)},
               1 << 14, [](const Bytes& in) {
                   security::WasmSandbox sandbox;
                   std::string err;
                   if (!sandbox.register_module("m", in, err)) return false;
                   for (const char* fn : {"f", "calc_tax", "spin", "read_oob", "sum", "dec_add", "dec_fee"}) {
                       (void)sandbox.call("m", fn, {2.0, 3.0});
                   }
                   return true;
               });

    // JSONL / NDJSON streaming importer: hostile nested/malformed lines must never crash or blow up memory
    f.campaign("jsonl",
               {to_bytes("{\"user\":{\"id\":\"00123\",\"name\":\"Alice\"},\"amount\":42.5,\"tags\":[1,2]}\n"
                         "{\"user\":{\"id\":\"1-2\",\"deep\":{\"a\":{\"b\":true}}},\"amount\":null}\n"),
                to_bytes("{\"x\":\"\\uD83D\\uDE00\",\"arr\":[[[]]]}\n{broken\n{\"k\":1e309}\n")},
               1 << 14, [](const Bytes& in) {
                   std::istringstream iss(to_string(in));
                   Workbook wb;
                   io::JsonlImportOptions opts;
                   opts.max_columns = 64;
                   opts.max_rows = 256;
                   opts.max_line_bytes = 8192;
                   opts.flatten_nested = !in.empty() && ((in[0] & 1) == 0);
                   auto rep = io::import_jsonl_stream(wb, "FuzzJsonl", iss, opts);
                   return rep.ok && rep.rows_loaded > 0;
               });

    // PII scanner: arbitrary cell strings must complete in linear time without crashing
    f.campaign("pii",
               {to_bytes("900115-1234567"), to_bytes("4532-0151-1283-0366"), to_bytes("alice@example.co.kr"),
                to_bytes("010-1234-5678"), to_bytes("+82-10-9876-5432"), to_bytes("sk-proj-AbCdEf1234567890XyZwVu9876"),
                to_bytes("AKIAIOSFODNN7EXAMPLE"), to_bytes("2026-11-29")},
               1 << 14, [](const Bytes& in) {
                   return security::PiiScanner::detect_cell_pii(to_string(in)).has_value();
               });

    // Tidy recipe JSON parser: mutated recipes must never crash or throw
    f.campaign("tidy-recipe",
               {to_bytes(R"({"version":1,"header_start_row":2,"header_row_count":2,"data_start_row":4,"unmerge_and_fill_down":true,"drop_subtotal_rows":true,"unpivot":true,"var_name":"Period","val_name":"Value","id_cols":[0,1],"value_cols":[2,3,4],"column_names":["Region","Item","1월","2월","3월"]})")},
               1 << 14, [](const Bytes& in) {
                   std::string err;
                   auto r = TidyRecipe::from_json(to_string(in), err);
                   if (!r) return false;
                   auto r2 = TidyRecipe::from_json(r->to_json(), err);
                   return r2.has_value();
               });

    // .aegis documents (JSON on disk)
    {
        const auto path = std::filesystem::temp_directory_path() / "aegis_fuzz_doc.aegis";
        const auto u8 = path.u8string();
        const std::string path_utf8(u8.begin(), u8.end());
        f.campaign("aegis-file",
                   {to_bytes(R"({"format":"AegisSheet-v1","version":2,"key_metadata":[],"sheets":[{"name":"S","frozen_rows":1,"max_row":3,"columns":[{"name":"A","type":"Any","unit":"","width_px":100,"values":[[0,"00123"],[1,"1-2","text"]],"formulas":[[2,"=A1&A2"]]}],"styles":[[0,0,{"b":true,"wrap":true}]],"row_heights":[[0,40]],"validations":[{"from":"A1","to":"A9","spec":"x,y"}],"merges":[["B1","C2"]]}],"commits":[]})"),
                    // Scenario branches: base/head snapshots with values, a formula, a style and an encrypted cell
                    to_bytes(R"({"format":"AegisSheet-v1","version":2,"key_metadata":[],"sheets":[{"name":"S","max_row":2,"columns":[{"name":"A","type":"Any","unit":"","width_px":100,"values":[[0,"10"],[1,"20"]]},{"name":"B","type":"Any","unit":"","width_px":100,"values":[]}]}],"commits":[],"active_scenario_branch":"main","scenario_branches":[{"name":"main","parent":"","base_commit_id":0,"created_ms":0,"base_snapshot":[{"name":"S","columns":[{"name":"A","type":"Any","unit":"","encrypted":false,"key_id":"","width_px":100},{"name":"B","type":"Any","unit":"","encrypted":false,"key_id":"","width_px":100}],"cells":[{"r":0,"c":0,"e":true,"v":"10"},{"r":1,"c":0,"e":true,"v":"20"}]}],"head_snapshot":[{"name":"S","columns":[{"name":"A","type":"Any","unit":"","encrypted":false,"key_id":"","width_px":100},{"name":"B","type":"Any","unit":"","encrypted":false,"key_id":"","width_px":100}],"cells":[{"r":0,"c":0,"e":true,"v":"10"},{"r":1,"c":0,"e":true,"v":"20"}]}]},{"name":"alt","parent":"main","base_commit_id":0,"created_ms":0,"base_snapshot":[{"name":"S","columns":[{"name":"A","type":"Any","unit":"","encrypted":false,"key_id":"","width_px":100},{"name":"B","type":"Any","unit":"","encrypted":false,"key_id":"","width_px":100}],"cells":[{"r":0,"c":0,"e":true,"v":"10"},{"r":1,"c":0,"e":true,"v":"20"}]}],"head_snapshot":[{"name":"S","columns":[{"name":"A","type":"Any","unit":"","encrypted":false,"key_id":"","width_px":100},{"name":"B","type":"Any","unit":"","encrypted":true,"key_id":"k","enc_uid":"u1","width_px":100}],"cells":[{"r":0,"c":0,"e":true,"v":"15","st":{"b":true}},{"r":2,"c":0,"e":true,"f":true,"v":"=A1+A2"},{"r":0,"c":1,"enc":true,"blob":{"n":"000102030405060708090a0b","c":"aabb","t":"00112233445566778899aabbccddeeff"}}]}]}]})")},
                   1 << 16, [&](const Bytes& in) {
                       {
                           std::ofstream out(path, std::ios::binary | std::ios::trunc);
                           out.write(reinterpret_cast<const char*>(in.data()), static_cast<std::streamsize>(in.size()));
                       }
                       Workbook wb;
                       security::CryptoKeyStore ks;
                       std::string err;
                       if (!mcp::load_aegis_file(wb, ks, path_utf8, err)) return false;
                       // Exercise branch switching and merging on whatever branches survived parsing
                       const auto branches = wb.versioning().list_scenario_branches();
                       for (const auto& b : branches) (void)wb.versioning().checkout_scenario_branch(wb, b.name, err);
                       for (const auto& b : branches) {
                           if (b.name == wb.versioning().active_scenario_branch()) continue;
                           (void)wb.versioning().merge_scenario_branch(wb, b.name, {}, "fuzz", MergeChoice::Theirs);
                       }
                       return true;
                   });
        // v3 container: the ZIP reader, the part merge and then the same JSON loader
        std::string zerr;
        auto v3_seed = io::zip_pack({{"mimetype", "application/vnd.aegissheet+zip"},
                                     {"workbook.json", R"({"format":"AegisSheet-v1","version":3,"key_metadata":[],"names":[{"name":"Rate","formula":"=0.1"}],"sheets":[{"name":"S","max_row":3,"columns_part":"sheets/0.json","notes":[["A1","n"]],"hidden_rows":[2]}]})"},
                                     {"sheets/0.json", R"J([{"name":"A","type":"Any","unit":"","width_px":100,"values":[[0,"10"],[1,"2026-03-15 18:30"]],"formulas":[[2,"=LET(x,A1,x*Rate)"]]}])J"},
                                     {"history.json", "[]"}},
                                    zerr);
        if (v3_seed) {
            f.campaign("aegis-v3", {*v3_seed}, 1 << 18, [&](const Bytes& in) {
                {
                    std::ofstream out(path, std::ios::binary | std::ios::trunc);
                    out.write(reinterpret_cast<const char*>(in.data()), static_cast<std::streamsize>(in.size()));
                }
                Workbook wb;
                security::CryptoKeyStore ks;
                std::string err;
                return mcp::load_aegis_file(wb, ks, path_utf8, err);
            });
        }
        std::error_code ec;
        std::filesystem::remove(path, ec);
    }

    std::cout << (f.failures ? "\nFUZZ FAILED: " : "\nFuzz corpus passed: ") << f.failures << " failure(s)\n";
    return f.failures ? 1 : 0;
}
