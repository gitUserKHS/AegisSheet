#include "security/pii_scanner.hpp"

#include <algorithm>
#include <array>
#include <cctype>
#include <set>

namespace aegis::security {

namespace {

inline bool is_digit_ch(char c) noexcept {
    return c >= '0' && c <= '9';
}

inline bool is_upper_ch(char c) noexcept {
    return c >= 'A' && c <= 'Z';
}

inline bool is_alpha_ch(char c) noexcept {
    return (c >= 'A' && c <= 'Z') || (c >= 'a' && c <= 'z');
}

inline bool is_alnum_ch(char c) noexcept {
    return is_alpha_ch(c) || is_digit_ch(c);
}

inline bool is_token_char(char c) noexcept {
    return is_alnum_ch(c) || c == '_' || c == '-' || c == '.';
}

inline bool is_word_boundary_left(std::string_view s, size_t pos) noexcept {
    return pos == 0 || !is_alnum_ch(s[pos - 1]);
}

inline bool is_word_boundary_right(std::string_view s, size_t pos) noexcept {
    return pos >= s.size() || !is_alnum_ch(s[pos]);
}

bool valid_yymmdd(int mm, int dd) noexcept {
    if (mm < 1 || mm > 12 || dd < 1) return false;
    static constexpr std::array<int, 12> kDays = {31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31};
    return dd <= kDays[static_cast<size_t>(mm - 1)];
}

bool valid_card_iin_and_length(std::string_view d) noexcept {
    const size_t n = d.size();
    if (n < 13 || n > 19) return false;

    auto prefix2 = [&]() -> int { return (d[0] - '0') * 10 + (d[1] - '0'); };
    auto prefix3 = [&]() -> int { return prefix2() * 10 + (d[2] - '0'); };
    auto prefix4 = [&]() -> int { return prefix3() * 10 + (d[3] - '0'); };

    // Visa: 4xxx (13, 16, or 19 digits)
    if (d[0] == '4') return n == 13 || n == 16 || n == 19;
    // Mastercard: 51-55 or 2221-2720 (16 digits)
    const int p2 = prefix2();
    const int p4 = prefix4();
    if ((p2 >= 51 && p2 <= 55) || (p4 >= 2221 && p4 <= 2720)) return n == 16;
    // American Express: 34, 37 (15 digits)
    if (p2 == 34 || p2 == 37) return n == 15;
    // Discover: 6011, 65, 644-649 (16 or 19 digits)
    const int p3 = prefix3();
    if (p4 == 6011 || p2 == 65 || (p3 >= 644 && p3 <= 649)) return n == 16 || n == 19;
    // JCB: 3528-3589 (16-19 digits)
    if (p4 >= 3528 && p4 <= 3589) return n >= 16 && n <= 19;
    // Diners Club: 300-305, 36, 38 (14 digits)
    if ((p3 >= 300 && p3 <= 305) || p2 == 36 || p2 == 38) return n == 14;
    // UnionPay: 62 (16-19 digits)
    if (p2 == 62) return n >= 16 && n <= 19;
    return false;
}

bool is_iso_date_literal(std::string_view s) noexcept {
    // Reject YYYY-MM-DD so dates are never misclassified as phone numbers
    if (s.size() != 10) return false;
    return is_digit_ch(s[0]) && is_digit_ch(s[1]) && is_digit_ch(s[2]) && is_digit_ch(s[3]) &&
           s[4] == '-' && is_digit_ch(s[5]) && is_digit_ch(s[6]) &&
           s[7] == '-' && is_digit_ch(s[8]) && is_digit_ch(s[9]);
}

bool has_mixed_secret_chars(std::string_view s) noexcept {
    bool has_alpha = false;
    bool has_digit = false;
    for (char c : s) {
        if (is_alpha_ch(c)) has_alpha = true;
        else if (is_digit_ch(c)) has_digit = true;
    }
    return has_alpha && has_digit;
}

bool match_api_token(std::string_view tok) noexcept {
    if (tok.size() < 18) return false;
    for (char c : tok) {
        if (!is_token_char(c)) return false;
    }

    auto check_prefix = [&](std::string_view pfx, size_t min_tail, bool require_mixed) -> bool {
        if (tok.size() < pfx.size() + min_tail) return false;
        if (tok.substr(0, pfx.size()) != pfx) return false;
        std::string_view tail = tok.substr(pfx.size());
        return !require_mixed || has_mixed_secret_chars(tail);
    };

    // Anthropic / OpenAI / Stripe keys
    if (check_prefix("sk-ant-", 16, true)) return true;
    if (check_prefix("sk-proj-", 16, true)) return true;
    if (check_prefix("sk-live-", 16, true)) return true;
    if (check_prefix("sk-test-", 16, true)) return true;
    if (check_prefix("sk-", 20, true)) return true;
    if (check_prefix("sk_live_", 16, true)) return true;
    if (check_prefix("sk_test_", 16, true)) return true;
    if (check_prefix("pk_live_", 16, true)) return true;
    if (check_prefix("rk_live_", 16, true)) return true;

    // GitHub / GitLab tokens
    if (check_prefix("github_pat_", 18, true)) return true;
    if (check_prefix("ghp_", 18, true)) return true;
    if (check_prefix("gho_", 18, true)) return true;
    if (check_prefix("ghu_", 18, true)) return true;
    if (check_prefix("ghs_", 18, true)) return true;
    if (check_prefix("ghr_", 18, true)) return true;
    if (check_prefix("glpat-", 16, true)) return true;

    // AWS Access Key ID: exact 20 uppercase alnum chars starting with AKIA or ASIA
    if (tok.size() == 20 && (tok.substr(0, 4) == "AKIA" || tok.substr(0, 4) == "ASIA")) {
        bool ok = true;
        for (size_t i = 4; i < 20; ++i) {
            if (!is_upper_ch(tok[i]) && !is_digit_ch(tok[i])) {
                ok = false;
                break;
            }
        }
        if (ok && has_mixed_secret_chars(tok.substr(4))) return true;
    }

    // Google API Key: AIza + 35 chars
    if (tok.size() == 39 && tok.substr(0, 4) == "AIza") {
        bool ok = true;
        for (size_t i = 4; i < 39; ++i) {
            if (!is_alnum_ch(tok[i]) && tok[i] != '_' && tok[i] != '-') {
                ok = false;
                break;
            }
        }
        if (ok && has_mixed_secret_chars(tok.substr(4))) return true;
    }

    // Slack tokens
    if (check_prefix("xoxb-", 16, true)) return true;
    if (check_prefix("xoxp-", 16, true)) return true;
    if (check_prefix("xoxa-", 16, true)) return true;
    if (check_prefix("xoxr-", 16, true)) return true;
    if (check_prefix("xoxs-", 16, true)) return true;

    // HuggingFace / SendGrid
    if (check_prefix("hf_", 20, true)) return true;
    if (tok.size() >= 30 && tok.substr(0, 3) == "SG.") {
        size_t second_dot = tok.find('.', 3);
        if (second_dot != std::string_view::npos && second_dot > 10 && tok.size() - second_dot > 10 &&
            has_mixed_secret_chars(tok.substr(3))) {
            return true;
        }
    }

    return false;
}

} // namespace

std::string_view to_string(PiiKind kind) noexcept {
    switch (kind) {
        case PiiKind::KoreanRrn: return "KoreanRrn";
        case PiiKind::CreditCard: return "CreditCard";
        case PiiKind::Email: return "Email";
        case PiiKind::PhoneNumber: return "PhoneNumber";
        case PiiKind::ApiKey: return "ApiKey";
    }
    return "Unknown";
}

std::string_view display_name_ko(PiiKind kind) noexcept {
    switch (kind) {
        case PiiKind::KoreanRrn: return "주민등록번호";
        case PiiKind::CreditCard: return "신용카드 번호";
        case PiiKind::Email: return "이메일";
        case PiiKind::PhoneNumber: return "전화번호";
        case PiiKind::ApiKey: return "API 키";
    }
    return "민감정보";
}

bool PiiScanner::luhn_valid(std::string_view digits) noexcept {
    if (digits.size() < 13 || digits.size() > 19) return false;
    bool all_same = true;
    int sum = 0;
    bool dbl = false;
    for (size_t i = digits.size(); i > 0; --i) {
        char c = digits[i - 1];
        if (!is_digit_ch(c)) return false;
        if (c != digits[0]) all_same = false;
        int d = c - '0';
        if (dbl) {
            d *= 2;
            if (d > 9) d -= 9;
        }
        sum += d;
        dbl = !dbl;
    }
    return !all_same && (sum % 10 == 0);
}

bool PiiScanner::korean_rrn_checksum_valid(std::string_view d) noexcept {
    if (d.size() != 13) return false;
    static constexpr std::array<int, 12> kW = {2, 3, 4, 5, 6, 7, 8, 9, 2, 3, 4, 5};
    int sum = 0;
    for (size_t i = 0; i < 12; ++i) {
        if (!is_digit_ch(d[i])) return false;
        sum += (d[i] - '0') * kW[i];
    }
    if (!is_digit_ch(d[12])) return false;
    int check = (11 - (sum % 11)) % 10;
    return check == (d[12] - '0');
}

bool PiiScanner::korean_corporate_checksum_valid(std::string_view d) noexcept {
    if (d.size() != 13) return false;
    int sum = 0;
    for (size_t i = 0; i < 12; ++i) {
        if (!is_digit_ch(d[i])) return false;
        sum += (d[i] - '0') * ((i % 2 == 0) ? 1 : 2);
    }
    if (!is_digit_ch(d[12])) return false;
    return (10 - (sum % 10)) % 10 == (d[12] - '0');
}

bool PiiScanner::ean13_valid(std::string_view d) noexcept {
    if (d.size() != 13) return false;
    int sum = 0;
    for (size_t i = 0; i < 12; ++i) {
        if (!is_digit_ch(d[i])) return false;
        sum += (d[i] - '0') * ((i % 2 == 0) ? 1 : 3);
    }
    if (!is_digit_ch(d[12])) return false;
    return (10 - (sum % 10)) % 10 == (d[12] - '0');
}

bool PiiScanner::has_korean_rrn(std::string_view text) noexcept {
    const size_t n = text.size();
    if (n < 13) return false;

    for (size_t i = 0; i + 13 <= n; ++i) {
        if (!is_digit_ch(text[i]) || !is_word_boundary_left(text, i)) continue;
        // Check 6-digit YYMMDD
        bool ymd_ok = true;
        for (size_t k = 0; k < 6; ++k) {
            if (!is_digit_ch(text[i + k])) { ymd_ok = false; break; }
        }
        if (!ymd_ok) continue;

        const int mm = (text[i + 2] - '0') * 10 + (text[i + 3] - '0');
        const int dd = (text[i + 4] - '0') * 10 + (text[i + 5] - '0');
        if (!valid_yymmdd(mm, dd)) continue;

        // Case A: YYMMDD-GXXXXXX (14 chars, supports both pre-2020 and post-2020 RRNs)
        if (i + 14 <= n && text[i + 6] == '-') {
            char g = text[i + 7];
            if (g >= '1' && g <= '8') {
                bool tail_ok = true;
                for (size_t k = 8; k < 14; ++k) {
                    if (!is_digit_ch(text[i + k])) { tail_ok = false; break; }
                }
                if (tail_ok && is_word_boundary_right(text, i + 14)) {
                    char d13[13];
                    for (size_t k = 0; k < 6; ++k) d13[k] = text[i + k];
                    for (size_t k = 0; k < 7; ++k) d13[6 + k] = text[i + 7 + k];
                    const std::string_view digits(d13, 13);
                    // 110111-1234567 style 법인등록번호: its own check digit holds and the RRN one does not
                    if (!korean_rrn_checksum_valid(digits) && korean_corporate_checksum_valid(digits)) continue;
                    return true;
                }
            }
        }

        // Case B: Unhyphenated 13 digits YYMMDDGXXXXXX (require valid RRN checksum to avoid barcode/ID false positives)
        char g = text[i + 6];
        if (g >= '1' && g <= '8') {
            bool tail_ok = true;
            for (size_t k = 7; k < 13; ++k) {
                if (!is_digit_ch(text[i + k])) { tail_ok = false; break; }
            }
            if (tail_ok && is_word_boundary_right(text, i + 13)) {
                const std::string_view digits = text.substr(i, 13);
                if (korean_rrn_checksum_valid(digits)) return true;
                // Since October 2020 the last 6 digits are random (no check digit), so a valid
                // birth date and gender digit is enough, unless the number is a product barcode
                // (EAN-13, Korean ones start with 880 and look like a date) or a corporate number
                if (!ean13_valid(digits) && !korean_corporate_checksum_valid(digits)) return true;
            }
        }
    }
    return false;
}

bool PiiScanner::has_credit_card(std::string_view text) noexcept {
    const size_t n = text.size();
    if (n < 13) return false;

    for (size_t i = 0; i < n; ++i) {
        if (!is_digit_ch(text[i]) || !is_word_boundary_left(text, i)) continue;
        // Do not start inside an ID like "ORD-4111-..." where '-' preceded immediately by a letter
        if (i >= 2 && text[i - 1] == '-' && is_alpha_ch(text[i - 2])) continue;

        char buf[24]{};
        size_t dlen = 0;
        size_t j = i;
        bool prev_sep = false;
        while (j < n && dlen < 20) {
            char c = text[j];
            if (is_digit_ch(c)) {
                buf[dlen++] = c;
                prev_sep = false;
                ++j;
            } else if ((c == '-' || c == ' ') && !prev_sep && j + 1 < n && is_digit_ch(text[j + 1])) {
                prev_sep = true;
                ++j;
            } else {
                break;
            }
        }
        if (dlen >= 13 && dlen <= 19 && is_word_boundary_right(text, j)) {
            std::string_view digits(buf, dlen);
            if (valid_card_iin_and_length(digits) && luhn_valid(digits)) {
                return true;
            }
        }
        i = (j > i) ? (j - 1) : i;
    }
    return false;
}

bool PiiScanner::has_email(std::string_view text) noexcept {
    const size_t n = text.size();
    if (n < 6) return false;

    auto is_local_ch = [](char c) noexcept {
        return is_alnum_ch(c) || c == '.' || c == '_' || c == '%' || c == '+' || c == '-';
    };
    auto is_dom_ch = [](char c) noexcept {
        return is_alnum_ch(c) || c == '-' || c == '.';
    };

    for (size_t at = 1; at + 4 < n; ++at) {
        if (text[at] != '@') continue;
        // Scan local part backwards
        size_t l = at;
        while (l > 0 && is_local_ch(text[l - 1])) --l;
        const size_t local_len = at - l;
        if (local_len == 0 || local_len > 64) continue;
        if (text[l] == '.' || text[at - 1] == '.') continue;
        bool bad_local = false;
        for (size_t k = l; k + 1 < at; ++k) {
            if (text[k] == '.' && text[k + 1] == '.') { bad_local = true; break; }
        }
        if (bad_local) continue;

        // Scan domain forwards
        size_t r = at + 1;
        while (r < n && is_dom_ch(text[r])) ++r;
        const size_t dom_len = r - (at + 1);
        if (dom_len < 4 || dom_len > 253) continue;
        std::string_view dom = text.substr(at + 1, dom_len);
        if (dom.front() == '.' || dom.back() == '.' || dom.front() == '-' || dom.back() == '-') continue;

        // Validate domain labels and TLD
        size_t dots = 0;
        size_t label_start = 0;
        bool dom_ok = true;
        for (size_t k = 0; k <= dom.size(); ++k) {
            if (k == dom.size() || dom[k] == '.') {
                const size_t llen = k - label_start;
                if (llen == 0 || llen > 63 || dom[label_start] == '-' || dom[k - 1] == '-') {
                    dom_ok = false;
                    break;
                }
                if (k == dom.size()) {
                    // Final label (TLD): 2..24 ASCII letters
                    if (llen < 2 || llen > 24) { dom_ok = false; break; }
                    for (size_t t = label_start; t < k; ++t) {
                        if (!is_alpha_ch(dom[t])) { dom_ok = false; break; }
                    }
                } else {
                    ++dots;
                }
                label_start = k + 1;
            }
        }
        if (dom_ok && dots >= 1) return true;
    }
    return false;
}

bool PiiScanner::has_phone_number(std::string_view text) noexcept {
    std::string_view trimmed = trim_sv(text);
    if (trimmed.size() < 9 || is_iso_date_literal(trimmed)) return false;

    // 0. Standalone unhyphenated landline / internet / safe numbers: 02 + 7..8 digits,
    //    0[3-6][1-5] + 7..8, 070 + 8, 050X + 8 (the whole cell must be the number)
    {
        bool all_d = true;
        for (char c : trimmed) {
            if (!is_digit_ch(c)) { all_d = false; break; }
        }
        const size_t n = trimmed.size();
        if (all_d && trimmed[0] == '0') {
            if (trimmed[1] == '2' && (n == 9 || n == 10)) return true;
            if (n >= 10 && n <= 11 && trimmed[1] >= '3' && trimmed[1] <= '6' && trimmed[2] >= '1' && trimmed[2] <= '5') return true;
            if (n == 11 && trimmed.substr(0, 3) == "070") return true;
            if (n == 12 && trimmed.substr(0, 3) == "050" && trimmed[3] >= '2' && trimmed[3] <= '8') return true;
        }
    }

    // 1. Standalone unhyphenated Korean mobile number: 01[016789] + 7..8 digits (total 10..11 digits)
    if ((trimmed.size() == 10 || trimmed.size() == 11) && trimmed[0] == '0' && trimmed[1] == '1' &&
        (trimmed[2] == '0' || trimmed[2] == '1' || trimmed[2] == '6' || trimmed[2] == '7' ||
         trimmed[2] == '8' || trimmed[2] == '9')) {
        bool all_d = true;
        for (char c : trimmed) {
            if (!is_digit_ch(c)) { all_d = false; break; }
        }
        if (all_d) return true;
    }

    const size_t n = trimmed.size();
    auto read_digits = [&](size_t& pos, size_t min_d, size_t max_d) -> size_t {
        size_t start = pos;
        while (pos < n && is_digit_ch(trimmed[pos])) ++pos;
        size_t cnt = pos - start;
        return (cnt >= min_d && cnt <= max_d) ? cnt : 0;
    };

    for (size_t i = 0; i < n; ++i) {
        // 2. International format: +CC-XX-XXXX-XXXX or +CC XXX XXX XXXX
        if (trimmed[i] == '+' && (i == 0 || !is_alnum_ch(trimmed[i - 1]))) {
            size_t p = i + 1;
            size_t cc = read_digits(p, 1, 3);
            if (cc == 0 || p >= n || (trimmed[p] != '-' && trimmed[p] != ' ')) continue;
            size_t total_d = cc;
            int groups = 0;
            while (p < n && (trimmed[p] == '-' || trimmed[p] == ' ')) {
                ++p;
                size_t g = read_digits(p, 2, 4);
                if (g == 0) { groups = 0; break; }
                total_d += g;
                ++groups;
            }
            if (groups >= 2 && total_d >= 9 && total_d <= 15 && is_word_boundary_right(trimmed, p)) {
                return true;
            }
            continue;
        }

        // 3. Parenthesized area code: (02) 1234-5678 or (555) 123-4567
        if (trimmed[i] == '(' && (i == 0 || !is_alnum_ch(trimmed[i - 1]))) {
            size_t p = i + 1;
            size_t area = read_digits(p, 2, 4);
            if (area == 0 || p >= n || trimmed[p] != ')') continue;
            ++p;
            if (p < n && (trimmed[p] == ' ' || trimmed[p] == '-')) ++p;
            size_t mid = read_digits(p, 3, 4);
            if (mid == 0 || p >= n || (trimmed[p] != '-' && trimmed[p] != ' ')) continue;
            ++p;
            size_t last = read_digits(p, 4, 4);
            if (last == 4 && is_word_boundary_right(trimmed, p)) return true;
            continue;
        }

        // 3b. 050X-XXXX-XXXX safe numbers (4-digit prefix) and an unhyphenated mobile inside a sentence
        if (is_digit_ch(trimmed[i]) && is_word_boundary_left(trimmed, i) && !(i > 0 && is_digit_ch(trimmed[i - 1]))) {
            size_t p = i;
            size_t run = read_digits(p, 1, 64);
            if (run == 4 && trimmed.substr(i, 3) == "050" && trimmed[i + 3] >= '2' && trimmed[i + 3] <= '8' &&
                p < n && (trimmed[p] == '-' || trimmed[p] == ' ')) {
                const char sep = trimmed[p];
                size_t q = p + 1;
                if (read_digits(q, 4, 4) == 4 && q < n && trimmed[q] == sep) {
                    ++q;
                    if (read_digits(q, 4, 4) == 4 && is_word_boundary_right(trimmed, q)) return true;
                }
            }
            if ((run == 10 || run == 11) && trimmed[i] == '0' && trimmed[i + 1] == '1' &&
                (trimmed[i + 2] == '0' || trimmed[i + 2] == '1' || trimmed[i + 2] == '6' || trimmed[i + 2] == '7' ||
                 trimmed[i + 2] == '8' || trimmed[i + 2] == '9') && is_word_boundary_right(trimmed, p)) {
                return true;
            }
        }

        // 4. Hyphenated/spaced Korean or NANP phone: XXX-XXXX-XXXX, 02-XXX-XXXX, 031-XXX-XXXX, 555-123-4567
        if (is_digit_ch(trimmed[i]) && is_word_boundary_left(trimmed, i)) {
            if (i >= 2 && trimmed[i - 1] == '-' && is_alpha_ch(trimmed[i - 2])) continue;
            size_t p = i;
            size_t g1 = read_digits(p, 2, 3);
            if (g1 == 0 || p >= n) continue;
            char sep = trimmed[p];
            if (sep != '-' && sep != ' ') continue;
            std::string_view area = trimmed.substr(i, g1);

            bool valid_kr_area = false;
            if (area == "02") valid_kr_area = true;
            else if (g1 == 3 && area[0] == '0') {
                if (area[1] == '1' && (area[2] == '0' || area[2] == '1' || area[2] == '6' ||
                                       area[2] == '7' || area[2] == '8' || area[2] == '9')) {
                    valid_kr_area = true;
                } else if (area == "070" || area == "050" || area == "080") {
                    valid_kr_area = true;
                } else if (area[1] >= '3' && area[1] <= '6' && area[2] >= '1' && area[2] <= '5') {
                    valid_kr_area = true;
                }
            }
            bool valid_nanp = (g1 == 3 && area[0] >= '2' && area[0] <= '9' && sep == '-');
            if (!valid_kr_area && !valid_nanp) continue;

            ++p;
            size_t g2 = read_digits(p, 3, 4);
            if (g2 == 0 || p >= n || trimmed[p] != sep) continue;
            if (valid_nanp && !valid_kr_area && g2 != 3) continue;
            ++p;
            size_t g3 = read_digits(p, 4, 4);
            if (g3 == 4 && is_word_boundary_right(trimmed, p)) return true;
        }
    }
    return false;
}

bool PiiScanner::has_api_key(std::string_view text) noexcept {
    const size_t n = text.size();
    if (n < 18) return false;
    size_t i = 0;
    while (i < n) {
        while (i < n && !is_token_char(text[i])) ++i;
        size_t start = i;
        while (i < n && is_token_char(text[i])) ++i;
        if (i - start >= 18) {
            if (match_api_token(text.substr(start, i - start))) return true;
        }
    }
    return false;
}

std::optional<PiiKind> PiiScanner::detect_cell_pii(std::string_view text) noexcept {
    if (text.empty()) return std::nullopt;
    if (has_api_key(text)) return PiiKind::ApiKey;
    if (has_korean_rrn(text)) return PiiKind::KoreanRrn;
    if (has_credit_card(text)) return PiiKind::CreditCard;
    if (has_email(text)) return PiiKind::Email;
    if (has_phone_number(text)) return PiiKind::PhoneNumber;
    return std::nullopt;
}

PiiScanReport PiiScanner::scan_columns(
    const Workbook& wb,
    std::string_view sheet_name,
    const std::vector<uint32_t>& col_indices,
    const PiiScanOptions& opts) {
    PiiScanReport report;
    const Sheet* sh = wb.get_sheet(sheet_name);
    if (!sh) return report;
    report.sheet = sh->name;

    std::set<uint32_t> unique_cols(col_indices.begin(), col_indices.end());
    for (uint32_t ci : unique_cols) {
        if (ci >= sh->columns.size()) continue;
        const Column& col = sh->columns[ci];
        // Fail-closed: never decrypt or inspect already-encrypted columns.
        // Also skip formula columns because CryptoKeyStore::encrypt_existing_column requires non-formula columns.
        if (col.schema.encrypted || !col.formulas_map().empty()) continue;

        auto rows = col.occupied_rows();
        if (rows.empty()) continue;

        uint64_t total_non_empty = 0;
        uint64_t total_matched = 0;
        bool row0_present = false;
        bool row0_matched = false;
        std::map<PiiKind, uint64_t> counts;

        for (uint64_t r : rows) {
            if (total_non_empty >= opts.max_rows_to_scan) break;
            CellValue v = col.get_raw_non_formula_value(r);
            if (v.is_empty() || v.is_error() || v.is_bool() || v.is_date()) continue;
            std::string text = v.to_display_string(false);
            if (trim_sv(text).empty()) continue;

            ++total_non_empty;
            auto hit = detect_cell_pii(text);
            if (r == 0) {
                row0_present = true;
                row0_matched = hit.has_value();
            }
            if (hit) {
                ++total_matched;
                ++counts[*hit];
            }
        }

        if (total_matched < opts.min_matches || total_non_empty == 0) continue;
        const bool high_risk = opts.always_flag_high_risk &&
            (counts.count(PiiKind::KoreanRrn) || counts.count(PiiKind::CreditCard) || counts.count(PiiKind::ApiKey));

        // If row 0 is a non-PII text header in a multi-row column, exclude it from the denominator
        uint64_t denom = total_non_empty;
        if (opts.skip_header_row && row0_present && !row0_matched && total_non_empty >= 2) {
            denom = total_non_empty - 1;
        }
        const double ratio = static_cast<double>(total_matched) / static_cast<double>(denom);
        if (ratio + 1e-12 < opts.match_threshold && !high_risk) continue;

        PiiKind dom = PiiKind::Email;
        uint64_t dom_cnt = 0;
        for (const auto& [k, cnt] : counts) {
            if (cnt > dom_cnt) {
                dom_cnt = cnt;
                dom = k;
            }
        }

        ColumnPiiFinding f;
        f.sheet = sh->name;
        f.col_idx = ci;
        f.col_name = col.schema.name;
        f.dominant_kind = dom;
        f.kind_counts = std::move(counts);
        f.non_empty_scanned = denom;
        f.matched_cells = total_matched;
        f.match_ratio = ratio;
        report.findings.push_back(std::move(f));
    }

    return report;
}

PiiScanReport PiiScanner::scan_sheet(
    const Workbook& wb,
    std::string_view sheet_name,
    const PiiScanOptions& opts) {
    const Sheet* sh = wb.get_sheet(sheet_name);
    if (!sh) return {};
    std::vector<uint32_t> cols(sh->columns.size());
    for (uint32_t i = 0; i < static_cast<uint32_t>(sh->columns.size()); ++i) cols[i] = i;
    return scan_columns(wb, sh->name, cols, opts);
}

} // namespace aegis::security
