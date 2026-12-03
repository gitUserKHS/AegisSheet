#include "core/style_map.hpp"

#include <algorithm>
#include <stdexcept>

namespace aegis {

namespace {

// Byte key identifying a style: equal styles have equal keys
std::string style_key(const CellStyle& st) {
    std::string k;
    k.reserve(48 + st.num_format.size());
    auto put32 = [&](uint32_t v) { k.append(reinterpret_cast<const char*>(&v), sizeof v); };
    k.push_back(static_cast<char>(st.borders));
    for (const auto& p : st.pens) {
        k.push_back(static_cast<char>(p.pattern));
        k.push_back(p.rgb ? 1 : 0);
        put32(p.rgb.value_or(0));
    }
    k.push_back(static_cast<char>((st.bold ? 1 : 0) | (st.italic ? 2 : 0) | (st.underline ? 4 : 0) | (st.wrap ? 8 : 0)));
    k.push_back(st.font_color ? 1 : 0);
    put32(st.font_color.value_or(0));
    k.push_back(st.fill_color ? 1 : 0);
    put32(st.fill_color.value_or(0));
    k.push_back(static_cast<char>(st.align));
    put32(static_cast<uint32_t>(st.font_name.size()));
    k += st.font_name;
    put32(st.font_tenths);
    k += st.num_format;
    return k;
}

} // namespace

// ---- iterator --------------------------------------------------------------------------------

void StyleMap::const_iterator::settle() {
    while (col_ != owner_->cols_.end() && col_->second.empty()) ++col_;
    if (col_ != owner_->cols_.end()) {
        run_ = col_->second.begin();
        row_ = run_->first;
    }
}

StyleMap::const_iterator& StyleMap::const_iterator::operator++() {
    if (row_ < run_->second.last) {
        ++row_;
        return *this;
    }
    ++run_;
    if (run_ != col_->second.end()) {
        row_ = run_->first;
        return *this;
    }
    ++col_;
    settle();
    return *this;
}

bool StyleMap::const_iterator::operator==(const const_iterator& o) const noexcept {
    if (owner_ != o.owner_) return false;
    const bool end_a = !owner_ || col_ == owner_->cols_.end();
    const bool end_b = !o.owner_ || o.col_ == o.owner_->cols_.end();
    if (end_a || end_b) return end_a == end_b;
    return col_ == o.col_ && run_ == o.run_ && row_ == o.row_;
}

StyleMap::const_iterator StyleMap::begin() const {
    const_iterator it;
    it.owner_ = this;
    it.col_ = cols_.begin();
    it.settle();
    return it;
}

StyleMap::const_iterator StyleMap::end() const {
    const_iterator it;
    it.owner_ = this;
    it.col_ = cols_.end();
    return it;
}

// ---- lookups ---------------------------------------------------------------------------------

StyleMap::Runs::iterator StyleMap::containing(Runs& runs, uint64_t row) {
    auto it = runs.upper_bound(row);
    if (it == runs.begin()) return runs.end();
    --it;
    return it->second.last >= row ? it : runs.end();
}

StyleMap::Runs::const_iterator StyleMap::containing(const Runs& runs, uint64_t row) {
    auto it = runs.upper_bound(row);
    if (it == runs.begin()) return runs.end();
    --it;
    return it->second.last >= row ? it : runs.end();
}

const CellStyle* StyleMap::get(CellCoord c) const noexcept {
    auto col = cols_.find(c.col);
    if (col == cols_.end()) return nullptr;
    auto run = containing(col->second, c.row);
    return run == col->second.end() ? nullptr : &pool_[run->second.id];
}

const CellStyle& StyleMap::at(CellCoord c) const {
    if (const CellStyle* st = get(c)) return *st;
    throw std::out_of_range("StyleMap::at: cell has no style");
}

StyleMap::const_iterator StyleMap::find(CellCoord c) const {
    auto col = cols_.find(c.col);
    if (col == cols_.end()) return end();
    auto run = containing(col->second, c.row);
    if (run == col->second.end()) return end();
    const_iterator it;
    it.owner_ = this;
    it.col_ = col;
    it.run_ = run;
    it.row_ = c.row;
    return it;
}

size_t StyleMap::run_count() const noexcept {
    size_t n = 0;
    for (const auto& [_, runs] : cols_) n += runs.size();
    return n;
}

// ---- changes ---------------------------------------------------------------------------------

uint32_t StyleMap::intern(const CellStyle& st) {
    // Imports set the same few styles millions of times: compare with the latest ones first
    for (uint32_t id : recent_)
        if (pool_[id] == st) return id;
    std::string key = style_key(st);
    auto [it, fresh] = ids_.try_emplace(std::move(key), static_cast<uint32_t>(pool_.size()));
    if (fresh) pool_.push_back(st);
    const uint32_t id = it->second;
    recent_.insert(recent_.begin(), id);
    if (recent_.size() > 8) recent_.pop_back();
    return id;
}

void StyleMap::put(CellCoord c, uint32_t id) {
    Runs& runs = cols_[c.col];
    const uint64_t row = c.row;
    auto it = containing(runs, row);
    if (it != runs.end()) {
        if (it->second.id == id) return;
        // Cut the row out of the run it sits in
        const uint64_t first = it->first, last = it->second.last;
        const uint32_t old = it->second.id;
        runs.erase(it);
        if (first < row) runs.emplace(first, Run{row - 1, old});
        if (row < last) runs.emplace(row + 1, Run{last, old});
    } else {
        ++count_;
    }
    uint64_t first = row, last = row;
    // Join the run ending just above and the run starting just below when they share the style
    if (row > 0) {
        auto above = containing(runs, row - 1);
        if (above != runs.end() && above->second.id == id && above->second.last == row - 1) {
            first = above->first;
            runs.erase(above);
        }
    }
    if (auto below = runs.find(row + 1); below != runs.end() && below->second.id == id) {
        last = below->second.last;
        runs.erase(below);
    }
    runs.emplace(first, Run{last, id});
}

void StyleMap::set(CellCoord c, const CellStyle& st) { put(c, intern(st)); }

bool StyleMap::emplace(CellCoord c, const CellStyle& st) {
    if (get(c)) return false;
    set(c, st);
    return true;
}

void StyleMap::edit(CellCoord c, const std::function<void(CellStyle&)>& fn) {
    const CellStyle* cur = get(c);
    CellStyle st = cur ? *cur : CellStyle{};
    fn(st);
    set(c, st);
}

size_t StyleMap::erase(CellCoord c) {
    auto col = cols_.find(c.col);
    if (col == cols_.end()) return 0;
    Runs& runs = col->second;
    auto it = containing(runs, c.row);
    if (it == runs.end()) return 0;
    const uint64_t first = it->first, last = it->second.last;
    const uint32_t id = it->second.id;
    runs.erase(it);
    if (first < c.row) runs.emplace(first, Run{c.row - 1, id});
    if (c.row < last) runs.emplace(c.row + 1, Run{last, id});
    if (runs.empty()) cols_.erase(col);
    --count_;
    return 1;
}

size_t StyleMap::erase_if(const std::function<bool(CellCoord, const CellStyle&)>& pred) {
    StyleMap kept;
    kept.pool_ = pool_;
    kept.ids_ = ids_;
    size_t removed = 0;
    for (const auto& [col, runs] : cols_)
        for (const auto& [first, run] : runs) {
            const CellStyle& st = pool_[run.id];
            for (uint64_t r = first;; ++r) {
                if (pred(CellCoord{r, col}, st)) ++removed;
                else kept.put(CellCoord{r, col}, run.id);
                if (r == run.last) break;
            }
        }
    *this = std::move(kept);
    return removed;
}

void StyleMap::clear() noexcept {
    cols_.clear();
    pool_.clear();
    ids_.clear();
    recent_.clear();
    count_ = 0;
}

bool StyleMap::operator==(const StyleMap& o) const {
    if (count_ != o.count_) return false;
    for (const auto& [col, runs] : cols_)
        for (const auto& [first, run] : runs) {
            const CellStyle& st = pool_[run.id];
            for (uint64_t r = first;; ++r) {
                const CellStyle* other = o.get(CellCoord{r, col});
                if (!other || !(*other == st)) return false;
                if (r == run.last) break;
            }
        }
    return true;
}

} // namespace aegis
