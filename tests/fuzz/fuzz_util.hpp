// Builders shared by the fuzz corpus (fuzz_main.cpp) and the hostile-input suite in test_main.cpp:
// a ZIP writer, a minimal but feature-rich XLSX package and a one-function WASM module emitter.
#pragma once
#include "io/xlsx.hpp"

#include <cstdint>
#include <string>
#include <string_view>
#include <vector>

namespace aegis_fuzz {

using Bytes = std::vector<uint8_t>;
inline Bytes to_bytes(std::string_view s) { return Bytes(s.begin(), s.end()); }
inline std::string to_string(const Bytes& b) { return std::string(b.begin(), b.end()); }

// ---------------------------------------------------------------------------
// Minimal ZIP writer (stored or deflated entries) for building XLSX packages
// ---------------------------------------------------------------------------
struct ZipEntry {
    std::string name;
    Bytes data;
    bool deflate = false;
    uint32_t declared_size = 0; // 0 = real size; otherwise lie about the uncompressed size
    bool streamed = false;      // general-purpose bit 3: zero sizes locally, data descriptor after the data
};

inline void put16(Bytes& o, uint32_t v) { o.push_back(uint8_t(v)); o.push_back(uint8_t(v >> 8)); }
inline void put32(Bytes& o, uint32_t v) { put16(o, v & 0xFFFF); put16(o, v >> 16); }

inline Bytes make_zip(const std::vector<ZipEntry>& entries) {
    Bytes out, central;
    for (const auto& e : entries) {
        const uint32_t crc = aegis::io::crc32(e.data);
        const Bytes payload = e.deflate ? aegis::io::deflate_raw(e.data) : e.data;
        const uint32_t usize = e.declared_size ? e.declared_size : static_cast<uint32_t>(e.data.size());
        const uint32_t offset = static_cast<uint32_t>(out.size());
        const uint32_t flags = e.streamed ? 0x0008 : 0;
        put32(out, 0x04034b50); put16(out, 20); put16(out, flags); put16(out, e.deflate ? 8 : 0);
        put16(out, 0); put16(out, 0x21);
        put32(out, e.streamed ? 0 : crc); put32(out, e.streamed ? 0 : uint32_t(payload.size())); put32(out, e.streamed ? 0 : usize);
        put16(out, uint32_t(e.name.size())); put16(out, 0);
        out.insert(out.end(), e.name.begin(), e.name.end());
        out.insert(out.end(), payload.begin(), payload.end());
        if (e.streamed) { put32(out, 0x08074b50); put32(out, crc); put32(out, uint32_t(payload.size())); put32(out, usize); }
        put32(central, 0x02014b50); put16(central, 20); put16(central, 20); put16(central, flags);
        put16(central, e.deflate ? 8 : 0); put16(central, 0); put16(central, 0x21); put32(central, crc);
        put32(central, uint32_t(payload.size())); put32(central, usize); put16(central, uint32_t(e.name.size()));
        put16(central, 0); put16(central, 0); put16(central, 0); put16(central, 0); put32(central, 0); put32(central, offset);
        central.insert(central.end(), e.name.begin(), e.name.end());
    }
    const uint32_t cd_offset = static_cast<uint32_t>(out.size());
    out.insert(out.end(), central.begin(), central.end());
    put32(out, 0x06054b50); put16(out, 0); put16(out, 0); put16(out, uint32_t(entries.size()));
    put16(out, uint32_t(entries.size())); put32(out, uint32_t(central.size())); put32(out, cd_offset); put16(out, 0);
    return out;
}

inline const char* kContentTypes =
    R"(<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>)";
inline const char* kRootRels =
    R"(<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>)";
inline const char* kWorkbook =
    R"(<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Fuzz" sheetId="1" r:id="rId1"/></sheets><definedNames><definedName name="_xlnm._FilterDatabase" localSheetId="0" hidden="1">Fuzz!$A$1:$C$4</definedName></definedNames></workbook>)";
inline const char* kWorkbookRels =
    R"(<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/><Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>)";
inline const char* kShared =
    R"(<?xml version="1.0" encoding="UTF-8"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="3" uniqueCount="3"><si><t>지역</t></si><si><t xml:space="preserve"> 서울 &amp; 부산 </t></si><si><r><t>rich</t></r><rPh><t>skip</t></rPh></si></sst>)";
inline const char* kStyles =
    R"(<?xml version="1.0" encoding="UTF-8"?><styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><numFmts count="1"><numFmt numFmtId="164" formatCode="#,##0.00&quot; kg&quot;"/></numFmts><fonts count="2"><font><sz val="11"/></font><font><b/><color rgb="FFFF0000"/></font></fonts><fills count="3"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/></patternFill></fill></fills><borders count="2"><border/><border><left style="thin"><color rgb="FF000000"/></left></border></borders><cellXfs count="3"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/><xf numFmtId="164" fontId="1" fillId="2" borderId="1" applyAlignment="1"><alignment horizontal="center" wrapText="1"/></xf><xf numFmtId="14" fontId="0" fillId="0" borderId="0"/></cellXfs><dxfs count="1"><dxf><font><b/></font><fill><patternFill><bgColor rgb="FFC6EFCE"/></patternFill></fill></dxf></dxfs></styleSheet>)";
inline const char* kSheet =
    R"(<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetViews><sheetView workbookViewId="0"><pane xSplit="1" ySplit="1" topLeftCell="B2" state="frozen"/></sheetView></sheetViews><cols><col min="1" max="3" width="14.5" customWidth="1"/></cols><sheetData><row r="1" ht="30" customHeight="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="inlineStr"><is><t>값</t></is></c><c r="C1" s="1"><v>1.5</v></c></row><row r="2"><c r="A2" t="s"><v>1</v></c><c r="B2"><v>42</v></c><c r="C2"><f>B2*2</f><v>84</v></c></row><row r="3"><c r="A3" t="b"><v>1</v></c><c r="B3" s="2"><v>45000</v></c><c r="C3"><f t="array" ref="C3:C4">SEQUENCE(2)</f><v>1</v></c></row><row r="4"><c r="A4" t="e"><v>#DIV/0!</v></c><c r="B4" t="str"><f>"a"&amp;"b"</f><v>ab</v></c></row></sheetData><autoFilter ref="A1:C4"><filterColumn colId="0"><filters blank="1"><filter val="지역"/></filters></filterColumn><filterColumn colId="1"><customFilters and="1"><customFilter operator="greaterThan" val="10"/><customFilter operator="lessThan" val="100"/></customFilters></filterColumn></autoFilter><mergeCells count="1"><mergeCell ref="A5:B6"/></mergeCells><conditionalFormatting sqref="B2:B4"><cfRule type="cellIs" dxfId="0" priority="1" operator="greaterThan"><formula>10</formula></cfRule><cfRule type="colorScale" priority="2"><colorScale><cfvo type="min"/><cfvo type="max"/><color rgb="FFF8696B"/><color rgb="FF63BE7B"/></colorScale></cfRule></conditionalFormatting><dataValidations count="2"><dataValidation type="list" sqref="A2:A9"><formula1>"서울,부산"</formula1></dataValidation><dataValidation type="whole" operator="between" sqref="B2:B9"><formula1>1</formula1><formula2>99</formula2></dataValidation></dataValidations></worksheet>)";

inline std::vector<ZipEntry> xlsx_parts(const std::string& sheet, const std::string& shared, const std::string& styles) {
    return {{"[Content_Types].xml", to_bytes(kContentTypes)},
            {"_rels/.rels", to_bytes(kRootRels)},
            {"xl/workbook.xml", to_bytes(kWorkbook)},
            {"xl/_rels/workbook.xml.rels", to_bytes(kWorkbookRels)},
            {"xl/worksheets/sheet1.xml", to_bytes(sheet), true},
            {"xl/sharedStrings.xml", to_bytes(shared)},
            {"xl/styles.xml", to_bytes(styles), true}};
}

// ---------------------------------------------------------------------------
// WASM module emitter (one function, optional memory)
// ---------------------------------------------------------------------------
inline void push_uleb(Bytes& o, uint32_t v) {
    do {
        uint8_t b = v & 0x7F;
        v >>= 7;
        if (v) b |= 0x80;
        o.push_back(b);
    } while (v);
}
inline Bytes wasm_module(std::vector<uint8_t> params, std::vector<uint8_t> results, const Bytes& body_ops, uint32_t memory_pages = 0) {
    Bytes bin{0x00, 0x61, 0x73, 0x6D, 0x01, 0x00, 0x00, 0x00};
    auto section = [&](uint8_t id, const Bytes& b) {
        bin.push_back(id);
        push_uleb(bin, uint32_t(b.size()));
        bin.insert(bin.end(), b.begin(), b.end());
    };
    Bytes type{1, 0x60};
    push_uleb(type, uint32_t(params.size()));
    type.insert(type.end(), params.begin(), params.end());
    push_uleb(type, uint32_t(results.size()));
    type.insert(type.end(), results.begin(), results.end());
    section(1, type);
    section(3, {1, 0});
    if (memory_pages) {
        Bytes mem{1, 0x00};
        push_uleb(mem, memory_pages);
        section(5, mem);
    }
    Bytes exp{1, 1, 'f', 0x00, 0x00};
    section(7, exp);
    Bytes body{0x00};
    body.insert(body.end(), body_ops.begin(), body_ops.end());
    Bytes code{1};
    push_uleb(code, uint32_t(body.size()));
    code.insert(code.end(), body.begin(), body.end());
    section(10, code);
    return bin;
}

} // namespace aegis_fuzz
