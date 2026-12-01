#pragma once
// Argument hints shown while typing a formula ("=VLOOKUP(" -> 찾을_값, 범위, 열_번호, [정확히_일치]).
// Parameters are separated by ", "; "..." marks a repeatable tail.
#include <algorithm>
#include <optional>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

namespace aegis::gui {

inline const std::unordered_map<std::string, std::wstring>& function_signatures() {
    static const std::unordered_map<std::string, std::wstring> k = {
        {"SUM", L"숫자1, [숫자2], ..."},
        {"AVERAGE", L"숫자1, [숫자2], ..."},
        {"AVG", L"숫자1, [숫자2], ..."},
        {"MIN", L"숫자1, [숫자2], ..."},
        {"MAX", L"숫자1, [숫자2], ..."},
        {"COUNT", L"값1, [값2], ..."},
        {"COUNTA", L"값1, [값2], ..."},
        {"COUNTBLANK", L"범위"},
        {"PRODUCT", L"숫자1, [숫자2], ..."},
        {"MEDIAN", L"숫자1, [숫자2], ..."},
        {"SUMPRODUCT", L"배열1, [배열2], ..."},
        {"LARGE", L"배열, k"},
        {"SMALL", L"배열, k"},
        {"STDEV", L"숫자1, [숫자2], ..."},
        {"STDEV.S", L"숫자1, [숫자2], ..."},
        {"STDEVP", L"숫자1, [숫자2], ..."},
        {"STDEV.P", L"숫자1, [숫자2], ..."},
        {"VAR", L"숫자1, [숫자2], ..."},
        {"VAR.S", L"숫자1, [숫자2], ..."},
        {"VARP", L"숫자1, [숫자2], ..."},
        {"VAR.P", L"숫자1, [숫자2], ..."},
        {"ABS", L"숫자"},
        {"ROUND", L"숫자, 자릿수"},
        {"ROUNDUP", L"숫자, 자릿수"},
        {"ROUNDDOWN", L"숫자, 자릿수"},
        {"INT", L"숫자"},
        {"TRUNC", L"숫자, [자릿수]"},
        {"MOD", L"숫자, 나눌_수"},
        {"POWER", L"숫자, 지수"},
        {"SQRT", L"숫자"},
        {"EXP", L"숫자"},
        {"LN", L"숫자"},
        {"LOG", L"숫자, [밑]"},
        {"LOG10", L"숫자"},
        {"PI", L""},
        {"SIGN", L"숫자"},
        {"CEILING", L"숫자, 배수"},
        {"CEILING.MATH", L"숫자, [배수], [모드]"},
        {"FLOOR", L"숫자, 배수"},
        {"FLOOR.MATH", L"숫자, [배수], [모드]"},
        {"AND", L"논리1, [논리2], ..."},
        {"OR", L"논리1, [논리2], ..."},
        {"NOT", L"논리"},
        {"XOR", L"논리1, [논리2], ..."},
        {"IF", L"조건, 참일_때_값, [거짓일_때_값]"},
        {"IFERROR", L"값, 오류일_때_값"},
        {"IFNA", L"값, #N/A일_때_값"},
        {"IFS", L"조건1, 값1, [조건2, 값2], ..."},
        {"SWITCH", L"식, 값1, 결과1, [기본값_또는_값2, 결과2], ..."},
        {"CHOOSE", L"번호, 값1, [값2], ..."},
        {"TRUE", L""},
        {"FALSE", L""},
        {"ISBLANK", L"값"},
        {"ISNUMBER", L"값"},
        {"ISTEXT", L"값"},
        {"ISERROR", L"값"},
        {"ISNA", L"값"},
        {"ISLOGICAL", L"값"},
        {"NA", L""},
        {"LEN", L"텍스트"},
        {"LEFT", L"텍스트, [글자_수]"},
        {"RIGHT", L"텍스트, [글자_수]"},
        {"MID", L"텍스트, 시작_위치, 글자_수"},
        {"UPPER", L"텍스트"},
        {"LOWER", L"텍스트"},
        {"PROPER", L"텍스트"},
        {"TRIM", L"텍스트"},
        {"CONCAT", L"텍스트1, [텍스트2], ..."},
        {"CONCATENATE", L"텍스트1, [텍스트2], ..."},
        {"TEXTJOIN", L"구분_기호, 빈_셀_무시, 텍스트1, [텍스트2], ..."},
        {"SUBSTITUTE", L"텍스트, 찾을_텍스트, 바꿀_텍스트, [몇_번째]"},
        {"REPLACE", L"텍스트, 시작_위치, 글자_수, 새_텍스트"},
        {"FIND", L"찾을_텍스트, 텍스트, [시작_위치]"},
        {"SEARCH", L"찾을_텍스트, 텍스트, [시작_위치]"},
        {"REPT", L"텍스트, 반복_횟수"},
        {"EXACT", L"텍스트1, 텍스트2"},
        {"VALUE", L"텍스트"},
        {"TEXT", L"값, 표시_형식"},
        {"SUMIF", L"범위, 조건, [합계_범위]"},
        {"COUNTIF", L"범위, 조건"},
        {"AVERAGEIF", L"범위, 조건, [평균_범위]"},
        {"SUMIFS", L"합계_범위, 조건_범위1, 조건1, [조건_범위2, 조건2], ..."},
        {"COUNTIFS", L"조건_범위1, 조건1, [조건_범위2, 조건2], ..."},
        {"AVERAGEIFS", L"평균_범위, 조건_범위1, 조건1, [조건_범위2, 조건2], ..."},
        {"MAXIFS", L"최대값_범위, 조건_범위1, 조건1, [조건_범위2, 조건2], ..."},
        {"MINIFS", L"최소값_범위, 조건_범위1, 조건1, [조건_범위2, 조건2], ..."},
        {"VLOOKUP", L"찾을_값, 범위, 열_번호, [정확히_일치]"},
        {"HLOOKUP", L"찾을_값, 범위, 행_번호, [정확히_일치]"},
        {"XLOOKUP", L"찾을_값, 찾을_범위, 반환_범위, [없을_때], [일치_유형], [검색_방향]"},
        {"MATCH", L"찾을_값, 찾을_범위, [일치_유형]"},
        {"INDEX", L"범위, 행_번호, [열_번호]"},
        {"ROW", L"[참조]"},
        {"COLUMN", L"[참조]"},
        {"ROWS", L"범위"},
        {"COLUMNS", L"범위"},
        {"TODAY", L""},
        {"DATE", L"연, 월, 일"},
        {"YEAR", L"날짜"},
        {"MONTH", L"날짜"},
        {"DAY", L"날짜"},
        {"WEEKDAY", L"날짜, [반환_유형]"},
        {"EDATE", L"시작_날짜, 개월_수"},
        {"EOMONTH", L"시작_날짜, 개월_수"},
        {"DATEDIF", L"시작_날짜, 끝_날짜, 단위"},
        {"DAYS", L"끝_날짜, 시작_날짜"},
        {"SEQUENCE", L"행_수, [열_수], [시작], [증가]"},
        {"SORT", L"배열, [정렬_기준_열], [정렬_순서], [열_방향]"},
        {"SORTBY", L"배열, 기준_배열1, [정렬_순서1], ..."},
        {"FILTER", L"배열, 포함_조건, [없을_때]"},
        {"UNIQUE", L"배열, [열_비교], [한_번만]"},
        {"TRANSPOSE", L"배열"},
        {"CONVERT_FX", L"금액, 원래_통화, 바꿀_통화, [날짜]"},
        {"NOW", L""},
        {"LET", L"이름1, 값1, [이름2, 값2, ...], 계산"},
        {"LAMBDA", L"매개변수1, [매개변수2, ...], 계산"},
        {"TIME", L"시, 분, 초"},
        {"HOUR", L"시간"},
        {"MINUTE", L"시간"},
        {"SECOND", L"시간"},
        {"TIMEVALUE", L"시간_텍스트"},
        {"DATEVALUE", L"날짜_텍스트"},
        {"NETWORKDAYS", L"시작_날짜, 끝_날짜, [휴일]"},
        {"WORKDAY", L"시작_날짜, 일수, [휴일]"},
        {"SUBTOTAL", L"함수_번호(1-11, 101-111), 참조1, ..."},
        {"AGGREGATE", L"함수_번호(1-19), 옵션(0-7), 참조1, [k]"},
        {"MODE", L"수1, ..."},
        {"MODE.SNGL", L"수1, ..."},
        {"PERCENTILE", L"배열, k"},
        {"PERCENTILE.INC", L"배열, k"},
        {"PERCENTILE.EXC", L"배열, k"},
        {"QUARTILE", L"배열, 사분위(0-4)"},
        {"QUARTILE.INC", L"배열, 사분위(0-4)"},
        {"QUARTILE.EXC", L"배열, 사분위(1-3)"},
        {"PMT", L"이율, 기간_수, 현재_가치, [미래_가치], [납입_시점]"},
        {"IPMT", L"이율, 기간, 기간_수, 현재_가치, [미래_가치], [납입_시점]"},
        {"PPMT", L"이율, 기간, 기간_수, 현재_가치, [미래_가치], [납입_시점]"},
        {"PV", L"이율, 기간_수, 납입액, [미래_가치], [납입_시점]"},
        {"FV", L"이율, 기간_수, 납입액, [현재_가치], [납입_시점]"},
        {"NPER", L"이율, 납입액, 현재_가치, [미래_가치], [납입_시점]"},
        {"RATE", L"기간_수, 납입액, 현재_가치, [미래_가치], [납입_시점], [추정값]"},
        {"NPV", L"할인율, 값1, ..."},
        {"IRR", L"값, [추정값]"},
        {"XNPV", L"할인율, 값, 날짜"},
        {"XIRR", L"값, 날짜, [추정값]"},
        {"WASM", L"모듈, 함수, [인수1], ..."},
    };
    return k;
}

inline std::vector<std::wstring> split_signature(std::wstring_view params) {
    std::vector<std::wstring> out;
    size_t pos = 0;
    while (pos < params.size()) {
        auto comma = params.find(L", ", pos);
        out.emplace_back(params.substr(pos, comma == std::wstring_view::npos ? std::wstring_view::npos : comma - pos));
        if (comma == std::wstring_view::npos) break;
        pos = comma + 2;
    }
    return out;
}

struct CallTip {
    std::string function; // upper-case name
    size_t argument = 0;  // zero-based index of the argument under the caret
};

// Innermost function call whose argument list contains `caret` (string literals are skipped).
inline std::optional<CallTip> call_at(std::wstring_view formula, size_t caret) {
    struct Frame {
        std::string name;
        size_t argument = 0;
    };
    std::vector<Frame> stack;
    bool in_string = false, in_sheet_quote = false;
    caret = std::min(caret, formula.size());
    for (size_t i = 0; i < caret; ++i) {
        wchar_t ch = formula[i];
        if (in_string) {
            if (ch == L'"') in_string = false;
            continue;
        }
        if (in_sheet_quote) {
            if (ch == L'\'') in_sheet_quote = false;
            continue;
        }
        if (ch == L'"') in_string = true;
        else if (ch == L'\'') in_sheet_quote = true;
        else if (ch == L'(') {
            size_t j = i;
            while (j > 0) {
                wchar_t p = formula[j - 1];
                if ((p >= L'A' && p <= L'Z') || (p >= L'a' && p <= L'z') || (p >= L'0' && p <= L'9') || p == L'.' || p == L'_')
                    --j;
                else
                    break;
            }
            std::string name;
            for (size_t k = j; k < i; ++k) {
                wchar_t c = formula[k];
                name.push_back(static_cast<char>(c >= L'a' && c <= L'z' ? c - 32 : c));
            }
            stack.push_back({std::move(name), 0});
        } else if (ch == L')') {
            if (!stack.empty()) stack.pop_back();
        } else if ((ch == L',' || ch == L';') && !stack.empty()) {
            ++stack.back().argument;
        }
    }
    while (!stack.empty() && stack.back().name.empty()) stack.pop_back(); // plain parentheses
    if (stack.empty()) return std::nullopt;
    return CallTip{stack.back().name, stack.back().argument};
}

} // namespace aegis::gui
