#include "core/regex_lite.hpp"

#include "core/types.hpp"

#include <algorithm>

namespace aegis {

namespace {

constexpr size_t kMaxPatternBytes = 2000;
constexpr int kMaxNesting = 64;
constexpr int kMaxRepeat = 1000;
constexpr size_t kMaxProgram = 20000;

struct Node {
    enum class Kind : uint8_t { Empty, Lit, Any, Class, Begin, End, Concat, Alt, Repeat };
    Kind kind = Kind::Empty;
    char32_t ch = 0;
    uint32_t cls = 0;
    int min = 0, max = 0; // Repeat; max < 0 = unbounded
    std::vector<std::unique_ptr<Node>> kids;
};

char32_t fold(char32_t c) {
    return (c >= U'A' && c <= U'Z') ? c + 32 : c;
}

} // namespace

class RegexCompiler {
public:
    RegexCompiler(RegexLite& re, std::u32string_view src) : re_(re), s_(src) {}

    bool compile(std::string& err) {
        if (s_.size() >= 4 && s_.substr(0, 4) == U"(?i)") {
            re_.icase_ = true;
            pos_ = 4;
        }
        auto root = parse_alt(0);
        if (!root) {
            err = err_;
            return false;
        }
        if (pos_ != s_.size()) {
            err = s_[pos_] == U')' ? "Unbalanced ')'" : "Unexpected character in pattern";
            return false;
        }
        if (!emit(*root)) {
            err = err_;
            return false;
        }
        push({RegexLite::Inst::Op::Match});
        if (!err_.empty()) {
            err = err_;
            return false;
        }
        return true;
    }

private:
    RegexLite& re_;
    std::u32string_view s_;
    size_t pos_ = 0;
    std::string err_;

    using P = std::unique_ptr<Node>;

    P fail(const char* msg) {
        if (err_.empty()) err_ = msg;
        return nullptr;
    }
    bool at_end() const { return pos_ >= s_.size(); }
    char32_t peek() const { return s_[pos_]; }

    P make(Node::Kind k) {
        auto n = std::make_unique<Node>();
        n->kind = k;
        return n;
    }

    P parse_alt(int depth) {
        if (depth > kMaxNesting) return fail("Pattern nesting too deep (limit 64)");
        auto first = parse_concat(depth);
        if (!first) return nullptr;
        if (at_end() || peek() != U'|') return first;
        auto alt = make(Node::Kind::Alt);
        alt->kids.push_back(std::move(first));
        while (!at_end() && peek() == U'|') {
            ++pos_;
            auto next = parse_concat(depth);
            if (!next) return nullptr;
            alt->kids.push_back(std::move(next));
        }
        return alt;
    }

    P parse_concat(int depth) {
        auto cat = make(Node::Kind::Concat);
        while (!at_end() && peek() != U'|' && peek() != U')') {
            auto r = parse_repeat(depth);
            if (!r) return nullptr;
            cat->kids.push_back(std::move(r));
        }
        if (cat->kids.empty()) return make(Node::Kind::Empty);
        if (cat->kids.size() == 1) return std::move(cat->kids.front());
        return cat;
    }

    bool parse_int(int& out) {
        size_t start = pos_;
        long v = 0;
        while (!at_end() && peek() >= U'0' && peek() <= U'9') {
            v = v * 10 + static_cast<long>(peek() - U'0');
            if (v > kMaxRepeat) {
                err_ = "Repetition count too large (limit 1000)";
                return false;
            }
            ++pos_;
        }
        out = static_cast<int>(v);
        return pos_ > start;
    }

    P parse_repeat(int depth) {
        auto atom = parse_atom(depth);
        if (!atom) return nullptr;
        bool quantified = false;
        while (!at_end()) {
            char32_t c = peek();
            int mn = 0, mx = 0;
            if (c == U'*') { mn = 0; mx = -1; ++pos_; }
            else if (c == U'+') { mn = 1; mx = -1; ++pos_; }
            else if (c == U'?') { mn = 0; mx = 1; ++pos_; }
            else if (c == U'{') {
                size_t save = pos_;
                ++pos_;
                int a = 0;
                if (!parse_int(a)) {
                    if (!err_.empty()) return nullptr;
                    pos_ = save; // literal '{'
                    break;
                }
                int b = a;
                if (!at_end() && peek() == U',') {
                    ++pos_;
                    if (!at_end() && peek() == U'}') b = -1;
                    else if (!parse_int(b)) return fail("Invalid {n,m} repetition");
                }
                if (at_end() || peek() != U'}') return fail("Unterminated {n,m} repetition");
                ++pos_;
                if (b >= 0 && b < a) return fail("Repetition {n,m} needs n <= m");
                mn = a;
                mx = b;
            } else {
                break;
            }
            if (quantified) return fail("Nothing to repeat");
            if (atom->kind == Node::Kind::Begin || atom->kind == Node::Kind::End || atom->kind == Node::Kind::Empty)
                return fail("Nothing to repeat");
            quantified = true;
            if (!at_end() && peek() == U'?') ++pos_; // lazy marker: same set of full matches
            auto rep = make(Node::Kind::Repeat);
            rep->min = mn;
            rep->max = mx;
            rep->kids.push_back(std::move(atom));
            atom = std::move(rep);
        }
        return atom;
    }

    uint32_t add_class(RegexLite::CharClass cls) {
        re_.classes_.push_back(std::move(cls));
        return static_cast<uint32_t>(re_.classes_.size() - 1);
    }

    static void add_shorthand(char32_t c, RegexLite::CharClass& cls, bool& negated_shorthand) {
        negated_shorthand = false;
        switch (c) {
            case U'd': cls.ranges.push_back({U'0', U'9'}); break;
            case U'w':
                cls.ranges.push_back({U'0', U'9'});
                cls.ranges.push_back({U'A', U'Z'});
                cls.ranges.push_back({U'a', U'z'});
                cls.ranges.push_back({U'_', U'_'});
                break;
            case U's':
                cls.ranges.push_back({U' ', U' '});
                cls.ranges.push_back({U'\t', U'\r'});
                break;
            default: break;
        }
    }

    static bool is_shorthand(char32_t c) {
        return c == U'd' || c == U'w' || c == U's' || c == U'D' || c == U'W' || c == U'S';
    }

    // Escaped literal: \t \n \r, or any punctuation taken verbatim. Letters/digits are reserved.
    std::optional<char32_t> escaped_literal(char32_t c) {
        if (c == U't') return U'\t';
        if (c == U'n') return U'\n';
        if (c == U'r') return U'\r';
        if (c == U'f') return U'\f';
        if (c == U'v') return U'\v';
        if ((c >= U'a' && c <= U'z') || (c >= U'A' && c <= U'Z') || (c >= U'0' && c <= U'9')) return std::nullopt;
        return c;
    }

    P parse_atom(int depth) {
        char32_t c = peek();
        if (c == U'(') {
            ++pos_;
            if (pos_ + 1 < s_.size() && peek() == U'?') {
                if (s_[pos_ + 1] != U':') return fail("Only (?:...) groups are supported");
                pos_ += 2;
            }
            auto inner = parse_alt(depth + 1);
            if (!inner) return nullptr;
            if (at_end() || peek() != U')') return fail("Missing ')'");
            ++pos_;
            return inner;
        }
        if (c == U'[') return parse_class();
        ++pos_;
        if (c == U'.') return make(Node::Kind::Any);
        if (c == U'^') return make(Node::Kind::Begin);
        if (c == U'$') return make(Node::Kind::End);
        if (c == U'*' || c == U'+' || c == U'?') return fail("Nothing to repeat");
        if (c == U'\\') {
            if (at_end()) return fail("Pattern ends with '\\'");
            char32_t e = peek();
            ++pos_;
            if (is_shorthand(e)) {
                RegexLite::CharClass cls;
                bool unused = false;
                add_shorthand(static_cast<char32_t>(e | 0x20), cls, unused);
                cls.negate = (e == U'D' || e == U'W' || e == U'S');
                auto n = make(Node::Kind::Class);
                n->cls = add_class(std::move(cls));
                return n;
            }
            auto lit = escaped_literal(e);
            if (!lit) return fail("Unsupported escape sequence");
            auto n = make(Node::Kind::Lit);
            n->ch = *lit;
            return n;
        }
        auto n = make(Node::Kind::Lit);
        n->ch = c;
        return n;
    }

    P parse_class() {
        ++pos_; // '['
        RegexLite::CharClass cls;
        if (!at_end() && peek() == U'^') {
            cls.negate = true;
            ++pos_;
        }
        bool first = true;
        while (true) {
            if (at_end()) return fail("Missing ']'");
            char32_t c = peek();
            if (c == U']' && !first) {
                ++pos_;
                break;
            }
            first = false;
            ++pos_;
            char32_t lo = c;
            if (c == U'\\') {
                if (at_end()) return fail("Missing ']'");
                char32_t e = peek();
                ++pos_;
                if (is_shorthand(e)) {
                    if (e == U'D' || e == U'W' || e == U'S') return fail("Negated shorthand inside [] is not supported");
                    bool unused = false;
                    add_shorthand(e, cls, unused);
                    continue;
                }
                auto lit = escaped_literal(e);
                if (!lit) return fail("Unsupported escape sequence");
                lo = *lit;
            }
            char32_t hi = lo;
            if (pos_ + 1 < s_.size() && peek() == U'-' && s_[pos_ + 1] != U']') {
                ++pos_;
                hi = peek();
                ++pos_;
                if (hi == U'\\') {
                    if (at_end()) return fail("Missing ']'");
                    auto lit = escaped_literal(peek());
                    ++pos_;
                    if (!lit) return fail("Unsupported escape sequence");
                    hi = *lit;
                }
                if (hi < lo) return fail("Invalid range in []");
            }
            cls.ranges.push_back({lo, hi});
        }
        auto n = make(Node::Kind::Class);
        n->cls = add_class(std::move(cls));
        return n;
    }

    // ---- code generation ----
    uint32_t push(RegexLite::Inst in) {
        if (re_.prog_.size() >= kMaxProgram) {
            if (err_.empty()) err_ = "Pattern expands to too many states (limit 20000)";
            return static_cast<uint32_t>(re_.prog_.size());
        }
        re_.prog_.push_back(in);
        return static_cast<uint32_t>(re_.prog_.size() - 1);
    }
    uint32_t here() const { return static_cast<uint32_t>(re_.prog_.size()); }
    bool full() const { return !err_.empty(); }

    bool emit(const Node& n) {
        using Op = RegexLite::Inst::Op;
        if (full()) return false;
        switch (n.kind) {
            case Node::Kind::Empty: return true;
            case Node::Kind::Lit: {
                RegexLite::Inst in{Op::Char};
                in.ch = re_.icase_ ? fold(n.ch) : n.ch;
                push(in);
                return !full();
            }
            case Node::Kind::Any: push({Op::Any}); return !full();
            case Node::Kind::Begin: push({Op::Begin}); return !full();
            case Node::Kind::End: push({Op::End}); return !full();
            case Node::Kind::Class: {
                RegexLite::Inst in{Op::Class};
                in.cls = n.cls;
                push(in);
                return !full();
            }
            case Node::Kind::Concat:
                for (const auto& k : n.kids)
                    if (!emit(*k)) return false;
                return true;
            case Node::Kind::Alt: {
                std::vector<uint32_t> jumps;
                for (size_t i = 0; i < n.kids.size(); ++i) {
                    if (i + 1 < n.kids.size()) {
                        uint32_t split = push({Op::Split});
                        if (full()) return false;
                        re_.prog_[split].x = here();
                        if (!emit(*n.kids[i])) return false;
                        jumps.push_back(push({Op::Jmp}));
                        if (full()) return false;
                        re_.prog_[split].y = here();
                    } else if (!emit(*n.kids[i])) {
                        return false;
                    }
                }
                for (uint32_t j : jumps) re_.prog_[j].x = here();
                return true;
            }
            case Node::Kind::Repeat: {
                const Node& body = *n.kids.front();
                for (int i = 0; i < n.min; ++i)
                    if (!emit(body)) return false;
                if (n.max < 0) {
                    uint32_t split = push({Op::Split});
                    if (full()) return false;
                    re_.prog_[split].x = here();
                    if (!emit(body)) return false;
                    RegexLite::Inst back{Op::Jmp};
                    back.x = split;
                    push(back);
                    if (full()) return false;
                    re_.prog_[split].y = here();
                    return true;
                }
                std::vector<uint32_t> splits;
                for (int i = n.min; i < n.max; ++i) {
                    uint32_t split = push({Op::Split});
                    if (full()) return false;
                    re_.prog_[split].x = here();
                    splits.push_back(split);
                    if (!emit(body)) return false;
                }
                for (uint32_t s : splits) re_.prog_[s].y = here();
                return true;
            }
        }
        return false;
    }
};

std::optional<RegexLite> RegexLite::compile(std::string_view pattern, std::string& out_error) {
    if (pattern.size() > kMaxPatternBytes) {
        out_error = "Pattern too long (limit 2000 bytes)";
        return std::nullopt;
    }
    if (!is_valid_utf8(pattern)) {
        out_error = "Pattern is not valid UTF-8";
        return std::nullopt;
    }
    RegexLite re;
    re.pattern_ = std::string(pattern);
    std::u32string src = utf8_to_u32(pattern);
    RegexCompiler c(re, src);
    if (!c.compile(out_error)) return std::nullopt;
    return re;
}

bool RegexLite::run(std::string_view text, bool anchored_full) const {
    const std::u32string in = utf8_to_u32(text);
    const size_t n = in.size();
    const size_t m = prog_.size();

    // Sparse sets of program counters for the current and next step
    struct List {
        std::vector<uint32_t> dense;
        std::vector<uint32_t> sparse;
        std::vector<uint32_t> threads; // consuming / Match instructions in this list
        void reset(size_t size) {
            dense.clear();
            threads.clear();
            if (sparse.size() < size) sparse.assign(size, 0);
        }
        bool insert(uint32_t pc) {
            uint32_t i = sparse[pc];
            if (i < dense.size() && dense[i] == pc) return false;
            sparse[pc] = static_cast<uint32_t>(dense.size());
            dense.push_back(pc);
            return true;
        }
    };
    List cur, next;
    cur.reset(m);
    next.reset(m);
    std::vector<uint32_t> stack;

    auto add = [&](List& list, uint32_t start, size_t pos) {
        stack.push_back(start);
        while (!stack.empty()) {
            uint32_t pc = stack.back();
            stack.pop_back();
            if (pc >= m || !list.insert(pc)) continue;
            const Inst& in_ = prog_[pc];
            switch (in_.op) {
                case Inst::Op::Jmp: stack.push_back(in_.x); break;
                case Inst::Op::Split:
                    stack.push_back(in_.y);
                    stack.push_back(in_.x);
                    break;
                case Inst::Op::Begin:
                    if (pos == 0) stack.push_back(pc + 1);
                    break;
                case Inst::Op::End:
                    if (pos == n) stack.push_back(pc + 1);
                    break;
                default: list.threads.push_back(pc); break;
            }
        }
    };

    auto class_has = [&](const CharClass& cls, char32_t c) {
        auto in_ranges = [&](char32_t x) {
            for (const auto& r : cls.ranges)
                if (x >= r.lo && x <= r.hi) return true;
            return false;
        };
        bool hit = in_ranges(c);
        if (!hit && icase_) {
            if (c >= U'a' && c <= U'z') hit = in_ranges(c - 32);
            else if (c >= U'A' && c <= U'Z') hit = in_ranges(c + 32);
        }
        return hit != cls.negate;
    };

    add(cur, 0, 0);
    for (size_t pos = 0;; ++pos) {
        for (uint32_t pc : cur.threads) {
            const Inst& in_ = prog_[pc];
            if (in_.op == Inst::Op::Match) {
                if (!anchored_full || pos == n) return true;
                continue;
            }
            if (pos >= n) continue;
            const char32_t c = in[pos];
            bool ok = false;
            switch (in_.op) {
                case Inst::Op::Char: ok = (icase_ ? fold(c) : c) == in_.ch; break;
                case Inst::Op::Any: ok = c != U'\n'; break;
                case Inst::Op::Class: ok = class_has(classes_[in_.cls], c); break;
                default: break;
            }
            if (ok) add(next, pc + 1, pos + 1);
        }
        if (pos >= n) break;
        if (!anchored_full) add(next, 0, pos + 1); // a match may start at any position
        std::swap(cur, next);
        next.reset(m);
        if (cur.threads.empty()) break;
    }
    return false;
}

bool RegexLite::full_match(std::string_view text) const {
    return run(text, true);
}

bool RegexLite::search(std::string_view text) const {
    return run(text, false);
}

} // namespace aegis
