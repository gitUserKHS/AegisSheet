#pragma once

#include <cstdint>
#include <memory>
#include <optional>
#include <string>
#include <string_view>
#include <vector>

namespace aegis {

// Small, dependency-free regular expression engine for data contracts and scanners.
//
// It compiles to a Thompson NFA and runs a Pike VM over UTF-8 code points, so matching
// is O(pattern x text) with no backtracking: hostile patterns such as (a+)+$ cannot
// stall the process, and nothing recurses at match time.
//
// Supported syntax:
//   literals (any UTF-8 text), .  [abc] [a-z] [^0-9]  \d \D \w \W \s \S
//   \. \\ \t \n \r and other escaped punctuation,  ( )  (?: )  |
//   * + ? {n} {n,} {n,m} (lazy '?' suffix accepted; matches are the same for
//   full-match tests),  ^ $ anchors, and a leading (?i) for ASCII case-insensitivity.
// Limits: pattern <= 2000 bytes, nesting <= 64, {n,m} bounds <= 1000, program <= 20000 ops.
class RegexLite {
public:
    static std::optional<RegexLite> compile(std::string_view pattern, std::string& out_error);

    // True when the whole text matches (implicit ^...$), as used by column contracts.
    [[nodiscard]] bool full_match(std::string_view text) const;
    // True when some substring matches.
    [[nodiscard]] bool search(std::string_view text) const;

    [[nodiscard]] const std::string& pattern() const noexcept { return pattern_; }

    struct Range {
        char32_t lo = 0, hi = 0;
    };
    struct Inst {
        enum class Op : uint8_t { Char, Any, Class, Split, Jmp, Begin, End, Match };
        Op op = Op::Match;
        char32_t ch = 0;
        uint32_t x = 0, y = 0;   // jump targets
        uint32_t cls = 0;        // index into classes_
    };
    struct CharClass {
        std::vector<Range> ranges;
        bool negate = false;
    };

private:
    std::string pattern_;
    std::vector<Inst> prog_;
    std::vector<CharClass> classes_;
    bool icase_ = false;

    [[nodiscard]] bool run(std::string_view text, bool anchored_full) const;
    friend class RegexCompiler;
};

} // namespace aegis
