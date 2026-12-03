#include "security/safe_io.hpp"
#include "security/platform_io.hpp"

#include <algorithm>
#include <cctype>
#include <charconv>
#include <cstring>
#include <fstream>
#include <sstream>

namespace aegis::security {

namespace {

bool is_plain_numeric(std::string_view s) noexcept {
    s = trim_sv(s);
    if (s.empty()) return false;
    double d = 0.0;
    auto [ptr, ec] = std::from_chars(s.data(), s.data() + s.size(), d);
    return ec == std::errc{} && ptr == s.data() + s.size();
}

uint16_t read_le16(std::span<const uint8_t> s, size_t off) noexcept {
    return static_cast<uint16_t>(s[off]) | (static_cast<uint16_t>(s[off + 1]) << 8);
}

uint32_t read_le32(std::span<const uint8_t> s, size_t off) noexcept {
    return static_cast<uint32_t>(s[off]) |
           (static_cast<uint32_t>(s[off + 1]) << 8) |
           (static_cast<uint32_t>(s[off + 2]) << 16) |
           (static_cast<uint32_t>(s[off + 3]) << 24);
}

bool is_unsafe_zip_path(std::string_view name) noexcept {
    if (name.empty()) return true;
    if (name.front() == '/' || name.front() == '\\') return true;
    if (name.size() >= 2 && std::isalpha(static_cast<unsigned char>(name[0])) && name[1] == ':') return true;
    if (name.find("..") != std::string_view::npos) {
        // Reject parent directory traversal components
        size_t pos = 0;
        while (pos < name.size()) {
            size_t sep = name.find_first_of("/\\", pos);
            std::string_view comp = (sep == std::string_view::npos) ? name.substr(pos) : name.substr(pos, sep - pos);
            if (comp == "..") return true;
            if (sep == std::string_view::npos) break;
            pos = sep + 1;
        }
    }
    if (name.find('\0') != std::string_view::npos) return true;
    return false;
}

} // namespace

bool is_formula_injection_payload(std::string_view field) noexcept {
    if (field.empty()) return false;
    char first = field.front();
    if (first == '=' || first == '@' || first == '\t' || first == '\r') {
        return true;
    }
    if ((first == '+' || first == '-') && !is_plain_numeric(field)) {
        return true;
    }
    return false;
}

std::string neutralize_csv_field(std::string_view field) {
    if (is_formula_injection_payload(field)) {
        return "'" + std::string(field);
    }
    return std::string(field);
}

namespace {

bool read_csv_records(std::span<const char> bytes, const CsvImportOptions& opts, CsvImportReport& rep,
                      std::vector<std::vector<std::string>>& rows, size_t preview_rows = 0,
                      bool partial_file = false) {
    if (bytes.size() > opts.max_file_bytes) {
        rep.ok = false;
        rep.error = "CSV exceeds maximum file size limit";
        return false;
    }
    // Excel's "CSV UTF-8" starts with a BOM; it is not part of the first header name
    if (bytes.size() >= 3 && static_cast<unsigned char>(bytes[0]) == 0xEF &&
        static_cast<unsigned char>(bytes[1]) == 0xBB && static_cast<unsigned char>(bytes[2]) == 0xBF) {
        bytes = bytes.subspan(3);
    }
    // Plain "CSV" from a Korean Excel is CP949 (the system ANSI code page). Stored as is, those
    // bytes would make the saved .aegis invalid UTF-8 and impossible to reopen.
    std::string converted;
    if (!is_valid_utf8(std::string_view(bytes.data(), bytes.size()))) {
        auto utf8 = ansi_to_utf8(std::string_view(bytes.data(), bytes.size()));
        if (!utf8 || !is_valid_utf8(*utf8)) {
            rep.ok = false;
            rep.error = "CSV is neither UTF-8 nor text in the system code page";
            return false;
        }
        converted = std::move(*utf8);
        bytes = std::span<const char>(converted.data(), converted.size());
        rep.converted_from_ansi = true;
        rep.warnings.push_back("Converted from the system code page (e.g. CP949) to UTF-8");
    }

    // Parse RFC-4180 CSV with strict bounds via std::span<const char>
    std::vector<std::string> current_row;
    std::string field;
    bool in_quotes = false;

    for (size_t i = 0; i < bytes.size(); ++i) {
        char c = bytes[i];
        if (in_quotes) {
            if (c == '"') {
                if (i + 1 < bytes.size() && bytes[i + 1] == '"') {
                    field.push_back('"');
                    ++i;
                } else {
                    in_quotes = false;
                }
            } else {
                field.push_back(c);
            }
        } else {
            if (c == '"' && field.empty()) {
                in_quotes = true;
            } else if (c == ',') {
                current_row.push_back(std::move(field));
                field.clear();
                if (current_row.size() > opts.max_columns) {
                    rep.ok = false;
                    rep.error = "CSV column count exceeds max_columns limit";
                    return false;
                }
            } else if (c == '\r' || c == '\n') {
                if (c == '\r' && i + 1 < bytes.size() && bytes[i + 1] == '\n') {
                    ++i;
                }
                current_row.push_back(std::move(field));
                field.clear();
                if (!(current_row.size() == 1 && current_row[0].empty())) {
                    rows.push_back(std::move(current_row));
                    if (preview_rows && rows.size() == preview_rows) return true;
                }
                current_row.clear();
            } else {
                field.push_back(c);
            }
        }
        if (field.size() > opts.max_field_bytes) {
            rep.ok = false;
            rep.error = "CSV field exceeds max_field_bytes limit (possible DoS)";
            return false;
        }
    }
    if (partial_file) return true; // the last record may be cut off by the preview byte limit
    if (in_quotes) {
        rep.ok = false;
        rep.error = "Malformed CSV: unterminated quoted field";
        return false;
    }
    if (!field.empty() || !current_row.empty()) {
        current_row.push_back(std::move(field));
        rows.push_back(std::move(current_row));
    }
    return true;
}

bool has_excess_fraction(std::string_view value) {
    const size_t dot = value.find('.');
    if (dot == std::string_view::npos) return false;
    auto fraction = value.substr(dot + 1);
    fraction = fraction.substr(0, fraction.find_first_not_of("0123456789"));
    while (!fraction.empty() && fraction.back() == '0') fraction.remove_suffix(1);
    return fraction.size() > 9;
}

ParseResult parse_csv_value(std::string_view raw, StrongType type, const Unit& unit) {
    if (type == StrongType::Decimal128 && has_excess_fraction(raw)) {
        return {false, CellValue::from_error(ErrorCode::TypeError), "Decimal128 stores up to 9 fractional digits"};
    }
    if (type == StrongType::Any) {
        auto parsed = parse_strict_value(raw, type, unit);
        if (!parsed.value.is_double()) return parsed;
        auto decimal = parse_csv_value(raw, StrongType::Decimal128, unit);
        if (decimal.ok) return decimal;
        return {true, CellValue::from_string(std::string(raw)), ""};
    }
    return parse_strict_value(raw, type, unit);
}

} // namespace

std::vector<std::vector<std::string>> preview_csv_file(const std::string& file_path) {
    std::ifstream input(utf8_to_fs_path(file_path), std::ios::binary);
    if (!input) return {};
    std::vector<char> bytes(256 * 1024);
    input.read(bytes.data(), static_cast<std::streamsize>(bytes.size()));
    bytes.resize(static_cast<size_t>(input.gcount()));
    const bool partial = input.peek() != std::char_traits<char>::eof();
    if (partial && !is_valid_utf8({bytes.data(), bytes.size()})) {
        // A UTF-8 code point crossing the byte limit must not trigger ANSI detection.
        for (size_t trim = 1; trim <= 3 && trim < bytes.size(); ++trim) {
            if (is_valid_utf8({bytes.data(), bytes.size() - trim})) {
                bytes.resize(bytes.size() - trim);
                break;
            }
        }
    }
    CsvImportReport rep;
    std::vector<std::vector<std::string>> rows;
    read_csv_records(bytes, {}, rep, rows, 3, partial);
    return rows;
}

CsvImportReport import_csv_safe(
    Workbook& wb,
    const std::string& sheet_name,
    std::span<const char> bytes,
    const CsvImportOptions& opts) {
    CsvImportReport rep;
    std::vector<std::vector<std::string>> rows;
    if (!read_csv_records(bytes, opts, rep, rows)) return rep;

    if (rows.empty() && opts.column_types.empty()) {
        wb.create_or_replace_sheet(sheet_name, {});
        return rep;
    }

    size_t start_row = 0;
    uint32_t ncols = 0;
    for (const auto& r : rows) {
        ncols = std::max(ncols, static_cast<uint32_t>(r.size()));
    }
    if (!opts.column_types.empty() && opts.column_types.rbegin()->first >= ncols) {
        rep.ok = false;
        rep.error = "A column type was specified for a column outside the CSV";
        return rep;
    }

    std::vector<std::string> headers(ncols);
    if (opts.has_header) {
        for (uint32_t c = 0; c < ncols; ++c) {
            headers[c] = (c < rows[0].size() && !trim_sv(rows[0][c]).empty())
                ? std::string(trim_sv(rows[0][c]))
                : ("Col" + std::to_string(c + 1));
        }
        start_row = 1;
    } else {
        for (uint32_t c = 0; c < ncols; ++c) {
            headers[c] = "Col" + std::to_string(c + 1);
        }
    }

    // Fields are stored as values and never compiled into formulas, so formula-like text is kept
    // exactly as written (prefixing "'" here corrupted "+82-10-...", "-50 kg" and "@user").
    // export_csv_safe() neutralises such fields when the data goes back out to a CSV file.
    if (opts.neutralize_formula_injection) {
        for (size_t r = start_row; r < rows.size(); ++r) {
            for (const auto& f : rows[r]) {
                if (is_formula_injection_payload(f)) ++rep.neutralized_injections;
            }
        }
        if (rep.neutralized_injections > 0) {
            rep.warnings.push_back(
                std::to_string(rep.neutralized_injections) +
                " formula-like field(s) kept as plain text (never evaluated)");
        }
    }

    // ---- Schema contract: split rows into loaded and quarantined ----
    std::vector<ColumnSchema> contract = opts.contract;
    if (contract.empty() && opts.reuse_sheet_contract) {
        if (const Sheet* existing = wb.get_sheet(sheet_name)) {
            for (const auto& col : existing->columns) {
                if (!col.schema.has_contract()) continue;
                ColumnSchema rule = col.schema;
                rule.encrypted = false; // an import never inherits encryption state
                rule.key_id.clear();
                rule.enc_uid.clear();
                contract.push_back(std::move(rule));
            }
        }
    }
    std::vector<int> contract_of(ncols, -1);
    std::vector<char> keep(rows.size(), 1);
    if (!contract.empty()) {
        rep.contract_applied = true;
        std::vector<std::string> missing;
        contract_of = bind_contract_columns(contract, headers, missing);
        for (const auto& m : missing) {
            auto it = std::find_if(contract.begin(), contract.end(), [&](const ColumnSchema& r) { return r.name == m; });
            if (it != contract.end() && it->not_null) {
                // Quarantining every row for a missing required column would only hide the real problem
                rep.ok = false;
                rep.error = "Required (not_null) contract column missing from CSV header: " + m;
                return rep;
            }
            rep.warnings.push_back("Contract column not found in CSV header: " + m);
        }
        ContractValidator validator(contract);
        if (!validator.ok()) {
            rep.ok = false;
            rep.error = "Invalid column contract: " + validator.error();
            return rep;
        }
        std::vector<std::string_view> fields(contract.size());
        for (size_t r = start_row; r < rows.size(); ++r) {
            std::fill(fields.begin(), fields.end(), std::string_view{});
            for (uint32_t c = 0; c < ncols; ++c) {
                if (contract_of[c] >= 0 && c < rows[r].size()) fields[static_cast<size_t>(contract_of[c])] = rows[r][c];
            }
            auto reasons = validator.check_row(fields);
            if (reasons.empty()) continue;
            keep[r] = 0;
            QuarantineRow q;
            q.source_row = r + 1;
            for (size_t i = 0; i < reasons.size(); ++i) {
                q.reason += (i ? "; " : "") + reasons[i];
                ++rep.violation_counts[reasons[i].substr(0, reasons[i].find(':'))];
            }
            q.fields = rows[r];
            q.fields.resize(ncols);
            rep.quarantined.push_back(std::move(q));
        }
        rep.rows_quarantined = rep.quarantined.size();
    }

    // Infer strict column types if requested (contract columns use the contract's type)
    std::vector<ColumnSchema> schemas;
    schemas.reserve(ncols);
    for (uint32_t c = 0; c < ncols; ++c) {
        ColumnSchema cs;
        cs.name = headers[c];
        cs.type = StrongType::Any;
        const auto override_type = opts.column_types.find(c);
        if (override_type != opts.column_types.end() && contract_of[c] >= 0 &&
            override_type->second != contract[static_cast<size_t>(contract_of[c])].type) {
            rep.ok = false;
            rep.error = "The selected type differs from the data contract for column '" + cs.name + "'";
            return rep;
        }
        if (contract_of[c] >= 0) {
            cs = contract[static_cast<size_t>(contract_of[c])];
            cs.name = headers[c];
            schemas.push_back(std::move(cs));
            continue;
        }
        if (override_type != opts.column_types.end()) {
            cs.type = override_type->second;
            for (size_t r = start_row; r < rows.size(); ++r) {
                if (keep[r] && c < rows[r].size() && !parse_csv_value(rows[r][c], cs.type, {}).ok) {
                    rep.ok = false;
                    rep.error = "Value in CSV record " + std::to_string(r + 1) + ", column '" + cs.name +
                                "' does not fit " + std::string(to_string(cs.type));
                    return rep;
                }
            }
            schemas.push_back(std::move(cs));
            continue;
        }

        if (opts.infer_schema && start_row < rows.size()) {
            bool all_empty = true;
            bool all_int = true;
            bool all_decimal = true;
            bool all_date = true;
            bool any_leading_zero_code = false;
            bool any_unit = false; // typed numeric storage would drop inline units

            for (size_t r = start_row; r < rows.size(); ++r) {
                if (!keep[r] || c >= rows[r].size()) continue;
                std::string_view v = trim_sv(rows[r][c]);
                if (v.empty()) continue;
                all_empty = false;

                if (v.size() >= 2 && v[0] == '0' && v[1] >= '0' && v[1] <= '9') {
                    any_leading_zero_code = true;
                }
                if (!IsoDate::parse(v).has_value()) all_date = false;
                auto pr_int = parse_strict_value(v, StrongType::Int64);
                if (!pr_int.ok) all_int = false;
                auto pr_decimal = parse_csv_value(v, StrongType::Decimal128, {});
                if (!pr_decimal.ok) all_decimal = false;
                if (pr_decimal.ok && !pr_decimal.value.unit.is_empty()) any_unit = true;
            }

            if (!all_empty) {
                if (any_leading_zero_code) cs.type = StrongType::String;
                else if (any_unit) cs.type = StrongType::Any; // keeps each value with its own unit
                else if (all_date) cs.type = StrongType::IsoDate;
                else if (all_int) cs.type = StrongType::Int64;
                else if (all_decimal) cs.type = StrongType::Decimal128;
                else cs.type = StrongType::String;
            }
        }
        schemas.push_back(std::move(cs));
    }

    wb.create_or_replace_sheet(sheet_name, std::move(schemas));
    Sheet* sh = wb.get_sheet(sheet_name);
    if (!sh) {
        rep.ok = false;
        rep.error = "Failed to initialize sheet";
        return rep;
    }

    uint64_t out_r = 0;
    for (size_t r = start_row; r < rows.size(); ++r) {
        if (!keep[r]) continue;
        for (uint32_t c = 0; c < rows[r].size(); ++c) {
            const std::string& cell_str = rows[r][c];
            if (cell_str.empty()) continue;
            const auto& schema = sh->columns[c].schema;
            auto pr = contract_of[c] >= 0 && schema.type != StrongType::Any
                ? parse_strict_value(cell_str, schema.type, schema.unit)
                : parse_csv_value(cell_str, schema.type, schema.unit);
            if (pr.ok) {
                sh->columns[c].set_value(out_r, pr.value);
            } else {
                sh->columns[c].set_value(out_r, CellValue::from_string(cell_str));
            }
        }
        ++out_r;
    }
    sh->max_row = out_r;
    rep.rows_loaded = out_r;
    rep.cols_loaded = ncols;
    if (rep.contract_applied) {
        const std::string loaded_name = sh->name; // write_quarantine may add a sheet and move `sh`
        std::string qerr;
        if (!wb.write_quarantine(loaded_name, headers, rep.quarantined, true, qerr)) {
            rep.ok = false;
            rep.error = qerr;
            return rep;
        }
        if (rep.rows_quarantined > 0) rep.quarantine_sheet = quarantine_sheet_name(loaded_name);
    }
    return rep;
}

CsvImportReport import_csv_file_safe(
    Workbook& wb,
    const std::string& sheet_name,
    const std::string& file_path,
    const CsvImportOptions& opts) {
    CsvImportReport rep;
    std::ifstream ifs(utf8_to_fs_path(file_path), std::ios::binary | std::ios::ate);
    if (!ifs) {
        rep.ok = false;
        rep.error = "Unable to open CSV file: " + file_path;
        return rep;
    }
    auto size = ifs.tellg();
    if (size < 0 || static_cast<size_t>(size) > opts.max_file_bytes) {
        rep.ok = false;
        rep.error = "CSV file exceeds size limit";
        return rep;
    }
    std::vector<char> buf(static_cast<size_t>(size));
    ifs.seekg(0);
    if (!buf.empty() && !ifs.read(buf.data(), static_cast<std::streamsize>(buf.size()))) {
        rep.ok = false;
        rep.error = "Failed reading CSV file";
        return rep;
    }
    return import_csv_safe(wb, sheet_name, buf, opts);
}

std::string export_csv_safe(
    const Workbook& wb,
    const std::string& sheet_name,
    bool escape_formula_injection,
    bool for_agent) {
    const Sheet* sh = wb.get_sheet(sheet_name);
    if (!sh) return "";

    std::ostringstream oss;
    auto write_escaped = [&](std::string s) {
        if (escape_formula_injection && is_formula_injection_payload(s)) {
            s = "'" + s;
        }
        bool quote = s.find_first_of(",\"\r\n") != std::string::npos;
        if (!quote) {
            oss << s;
        } else {
            oss << '"';
            for (char ch : s) {
                if (ch == '"') oss << "\"\"";
                else oss << ch;
            }
            oss << '"';
        }
    };

    for (size_t c = 0; c < sh->columns.size(); ++c) {
        if (c > 0) oss << ',';
        write_escaped(sh->columns[c].schema.name);
    }
    oss << '\n';

    for (uint64_t r = 0; r < sh->max_row; ++r) {
        for (uint32_t c = 0; c < sh->columns.size(); ++c) {
            if (c > 0) oss << ',';
            // Lossless value (exact doubles) so CSV round-trips do not silently truncate digits
            write_escaped(wb.get_cell_value(sh->name, CellCoord{r, c}, for_agent).to_storage_string(true));
        }
        oss << '\n';
    }
    return oss.str();
}

ZipValidationResult validate_zip_archive_safe(
    std::span<const uint8_t> data,
    const ZipSecurityOptions& opts) {
    // The central directory is the authority (as for every ZIP reader): each entry is checked
    // there and against its local header. Walking local headers one after another, as before,
    // rejected streamed archives (general-purpose bit 3), whose local headers carry zero sizes
    // and are followed by a data descriptor.
    ZipValidationResult res;
    auto fail = [&](std::string why) {
        res.safe = false;
        res.reason = std::move(why);
        return res;
    };
    if (data.size() < 22) return fail("Truncated or invalid ZIP archive");

    size_t eocd = std::string::npos;
    const size_t lowest = data.size() > 22 + 65535 ? data.size() - 22 - 65535 : 0;
    for (size_t pos = data.size() - 22 + 1; pos-- > lowest;) {
        if (read_le32(data, pos) == 0x06054B50U) {
            eocd = pos;
            break;
        }
    }
    if (eocd == std::string::npos) return fail("No valid ZIP entries found (missing end of central directory)");
    const uint16_t total = read_le16(data, eocd + 10);
    const uint32_t cd_size = read_le32(data, eocd + 12);
    const uint32_t cd_offset = read_le32(data, eocd + 16);
    if (total == 0xFFFF || cd_size == 0xFFFFFFFFU || cd_offset == 0xFFFFFFFFU)
        return fail("ZIP64 archives are not supported");
    if (static_cast<uint64_t>(cd_offset) + cd_size > eocd) return fail("ZIP central directory exceeds archive bounds");
    if (total == 0) return fail("No valid ZIP entries found");
    if (total > opts.max_entries) return fail("ZIP entry count exceeds security limit");

    std::vector<std::pair<uint64_t, uint64_t>> spans; // [local header, end of data) per entry
    spans.reserve(total);
    size_t pos = cd_offset;
    for (uint32_t i = 0; i < total; ++i) {
        if (pos + 46 > static_cast<size_t>(cd_offset) + cd_size || read_le32(data, pos) != 0x02014B50U)
            return fail("Truncated ZIP central directory");
        const uint16_t flags = read_le16(data, pos + 8);
        const uint32_t comp_size = read_le32(data, pos + 20);
        const uint32_t uncomp_size = read_le32(data, pos + 24);
        const uint16_t name_len = read_le16(data, pos + 28);
        const uint16_t extra_len = read_le16(data, pos + 30);
        const uint16_t comment_len = read_le16(data, pos + 32);
        const uint32_t local = read_le32(data, pos + 42);
        if (pos + 46 + name_len + extra_len + comment_len > static_cast<size_t>(cd_offset) + cd_size)
            return fail("ZIP central directory entry exceeds archive bounds");
        const std::string_view fname(reinterpret_cast<const char*>(data.data() + pos + 46), name_len);
        if (is_unsafe_zip_path(fname)) return fail("Unsafe ZIP central directory path traversal: " + std::string(fname));
        if (comp_size == 0xFFFFFFFFU || uncomp_size == 0xFFFFFFFFU || local == 0xFFFFFFFFU)
            return fail("ZIP64 archives are not supported");

        ++res.entry_count;
        res.total_compressed += comp_size;
        res.declared_uncompressed += uncomp_size;
        if (uncomp_size > opts.max_uncompressed_bytes || res.declared_uncompressed > opts.max_uncompressed_bytes)
            return fail("ZIP bomb blocked: uncompressed size exceeds limit");
        const double ratio = static_cast<double>(uncomp_size) / static_cast<double>(std::max<uint32_t>(1, comp_size));
        if (uncomp_size > 1024 && ratio > opts.max_compression_ratio)
            return fail("ZIP bomb blocked: suspicious compression ratio");

        // The local header must exist, name the same file and leave room for the data
        if (static_cast<uint64_t>(local) + 30 > cd_offset || read_le32(data, local) != 0x04034B50U)
            return fail("ZIP local file header missing for " + std::string(fname));
        const uint16_t lflags = read_le16(data, local + 6);
        const uint32_t lcomp = read_le32(data, local + 18);
        const uint32_t luncomp = read_le32(data, local + 22);
        const uint16_t lname = read_le16(data, local + 26);
        const uint16_t lextra = read_le16(data, local + 28);
        const uint64_t data_off = static_cast<uint64_t>(local) + 30 + lname + lextra;
        if (data_off + comp_size > cd_offset) return fail("ZIP entry payload truncated or oversized");
        const std::string_view lfname(reinterpret_cast<const char*>(data.data() + local + 30), lname);
        if (lfname != fname) return fail("ZIP local header names a different file than the central directory");
        const bool streamed = (flags & 0x0008) || (lflags & 0x0008); // sizes follow in a data descriptor
        if (!streamed && (lcomp != comp_size || luncomp != uncomp_size))
            return fail("ZIP local header sizes disagree with the central directory");
        if (streamed && ((lcomp != 0 && lcomp != comp_size) || (luncomp != 0 && luncomp != uncomp_size)))
            return fail("ZIP local header sizes disagree with the central directory");
        spans.emplace_back(local, data_off + comp_size);
        pos += 46 + name_len + extra_len + comment_len;
    }
    // Entries may not share bytes: overlapping entries are the classic quine/overlap ZIP bomb
    std::sort(spans.begin(), spans.end());
    for (size_t i = 1; i < spans.size(); ++i)
        if (spans[i].first < spans[i - 1].second) return fail("ZIP bomb blocked: overlapping entries");
    return res;
}

XmlValidationResult validate_xml_safe(std::string_view xml) {
    // OOXML parts are UTF-8 (a UTF-8 BOM is allowed). Malformed bytes would otherwise flow into cell
    // strings and break every later UTF-8 -> UTF-16 conversion.
    std::string_view body = xml;
    if (body.starts_with("\xEF\xBB\xBF")) body.remove_prefix(3);
    if (!is_valid_utf8(body)) return {false, "Malformed XML: the part is not valid UTF-8"};
    std::string up = ascii_upper(xml);
    if (up.find("<!DOCTYPE") != std::string::npos) {
        return {false, "XXE blocked: <!DOCTYPE declarations are forbidden"};
    }
    if (up.find("<!ENTITY") != std::string::npos) {
        return {false, "XXE / Billion-Laughs blocked: <!ENTITY declarations are forbidden"};
    }
    if (up.find("SYSTEM \"") != std::string::npos || up.find("PUBLIC \"") != std::string::npos) {
        return {false, "XXE blocked: external SYSTEM/PUBLIC entity references are forbidden"};
    }
    return {true, ""};
}

void ExternalDataPolicy::add_allowed_domain(std::string domain) {
    allowed_domains_.push_back(ascii_lower(trim_sv(domain)));
}

void ExternalDataPolicy::clear_allowed_domains() {
    allowed_domains_.clear();
}

void ExternalDataPolicy::set_approval_callback(std::function<bool(std::string_view url)> cb) {
    approval_cb_ = std::move(cb);
}

ExternalDataPolicy::Decision ExternalDataPolicy::check_access(std::string_view url) const {
    std::string low = ascii_lower(trim_sv(url));
    if (low.rfind("https://", 0) != 0) {
        return {false, "Zero-Trust policy blocks non-HTTPS external request"};
    }
    std::string_view rest = std::string_view(low).substr(8);
    size_t slash = rest.find_first_of(":/?#");
    std::string_view host = (slash == std::string_view::npos) ? rest : rest.substr(0, slash);
    if (host.empty()) {
        return {false, "Invalid host in external URL"};
    }

    bool in_allowlist = false;
    for (const auto& dom : allowed_domains_) {
        if (host == dom || (host.size() > dom.size() + 1 &&
                            host.substr(host.size() - dom.size()) == dom &&
                            host[host.size() - dom.size() - 1] == '.')) {
            in_allowlist = true;
            break;
        }
    }
    if (!in_allowlist) {
        return {false, "Domain '" + std::string(host) + "' is not in Zero-Trust allowlist"};
    }

    if (!approval_cb_ || !approval_cb_(url)) {
        return {false, "Explicit user approval required for external URL: " + std::string(url)};
    }
    return {true, "Allowed (allowlisted + explicitly approved)"};
}

} // namespace aegis::security
