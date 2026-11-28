#include "core/dag.hpp"

#include <algorithm>
#include <queue>
#include <sstream>

namespace aegis {

// ============================================================================
// ThreadPool
// ============================================================================
ThreadPool::ThreadPool(size_t num_threads) {
    if (num_threads == 0) {
        num_threads = std::max<size_t>(2, std::thread::hardware_concurrency());
        num_threads = std::min<size_t>(num_threads, 16);
    }
    workers_.reserve(num_threads);
    for (size_t i = 0; i < num_threads; ++i) {
        workers_.emplace_back([this]() {
            while (true) {
                std::function<void()> task;
                {
                    std::unique_lock<std::mutex> lock(mu_);
                    cv_.wait(lock, [this]() { return stopping_ || !tasks_.empty(); });
                    if (stopping_ && tasks_.empty()) return;
                    task = std::move(tasks_.front());
                    tasks_.pop();
                }
                task();
            }
        });
    }
}

ThreadPool::~ThreadPool() {
    {
        std::lock_guard<std::mutex> lock(mu_);
        stopping_ = true;
    }
    cv_.notify_all();
    for (auto& w : workers_) {
        if (w.joinable()) w.join();
    }
}

// ============================================================================
// DagInspection
// ============================================================================
std::string DagInspection::to_dot() const {
    std::ostringstream oss;
    oss << "digraph AegisDAG {\n  rankdir=LR;\n";
    for (const auto& n : nodes) {
        std::string lbl = n.label();
        if (n == center) {
            oss << "  \"" << lbl << "\" [style=filled, fillcolor=\"#2563eb\", fontcolor=white];\n";
        } else {
            oss << "  \"" << lbl << "\";\n";
        }
    }
    for (const auto& e : edges) {
        oss << "  \"" << e.from.label() << "\" -> \"" << e.to.label() << "\"";
        if (e.is_range && !e.range_label.empty()) {
            oss << " [label=\"" << e.range_label << "\"]";
        }
        oss << ";\n";
    }
    oss << "}\n";
    return oss.str();
}

// ============================================================================
// DependencyGraph
// ============================================================================
void DependencyGraph::remove_formula(const FullCellKey& cell) {
    auto it = forward_point_.find(cell);
    if (it == forward_point_.end()) return;

    for (const auto& p : it->second.points) {
        auto dit = point_dependents_.find(p);
        if (dit != point_dependents_.end()) {
            auto& vec = dit->second;
            vec.erase(std::remove(vec.begin(), vec.end(), cell), vec.end());
            if (vec.empty()) point_dependents_.erase(dit);
        }
    }

    for (const auto& r : it->second.ranges) {
        SheetColKey sc{r.sheet, r.col};
        auto rit = range_dependents_.find(sc);
        if (rit != range_dependents_.end()) {
            auto& vec = rit->second;
            vec.erase(
                std::remove_if(vec.begin(), vec.end(), [&](const RangeDependent& d) {
                    return d.dependent == cell && d.r0 == r.r0 && d.r1 == r.r1;
                }),
                vec.end());
            if (vec.empty()) range_dependents_.erase(rit);
        }
    }

    forward_point_.erase(it);
}

void DependencyGraph::set_formula_deps(
    const FullCellKey& cell,
    std::vector<FullCellKey> point_deps,
    std::vector<RangeSub> range_deps) {
    remove_formula(cell);

    // Deduplicate
    std::sort(point_deps.begin(), point_deps.end());
    point_deps.erase(std::unique(point_deps.begin(), point_deps.end()), point_deps.end());

    for (const auto& p : point_deps) {
        point_dependents_[p].push_back(cell);
    }
    for (const auto& r : range_deps) {
        range_dependents_[SheetColKey{r.sheet, r.col}].push_back(RangeDependent{r.r0, r.r1, cell});
    }

    forward_point_[cell] = FormulaDeps{std::move(point_deps), std::move(range_deps)};
}

void DependencyGraph::clear() {
    forward_point_.clear();
    point_dependents_.clear();
    range_dependents_.clear();
}

void DependencyGraph::collect_direct_dependents(const FullCellKey& cell, std::vector<FullCellKey>& out) const {
    if (auto it = point_dependents_.find(cell); it != point_dependents_.end()) {
        for (const auto& d : it->second) out.push_back(d);
    }
    if (auto rit = range_dependents_.find(SheetColKey{cell.sheet, cell.coord.col}); rit != range_dependents_.end()) {
        for (const auto& sub : rit->second) {
            if (cell.coord.row >= sub.r0 && cell.coord.row <= sub.r1) {
                out.push_back(sub.dependent);
            }
        }
    }
}

RecalcPlan DependencyGraph::collect_dirty_and_plan(const std::vector<FullCellKey>& changed_cells) const {
    RecalcPlan plan;
    std::unordered_set<FullCellKey, FullCellKeyHash> dirty;
    std::queue<FullCellKey> bfs;

    for (const auto& c : changed_cells) {
        if (forward_point_.find(c) != forward_point_.end()) {
            if (dirty.insert(c).second) {
                bfs.push(c);
            }
        } else {
            std::vector<FullCellKey> direct;
            collect_direct_dependents(c, direct);
            for (const auto& d : direct) {
                if (dirty.insert(d).second) {
                    bfs.push(d);
                }
            }
        }
    }

    while (!bfs.empty()) {
        FullCellKey cur = bfs.front();
        bfs.pop();
        std::vector<FullCellKey> direct;
        collect_direct_dependents(cur, direct);
        for (const auto& d : direct) {
            if (dirty.insert(d).second) {
                bfs.push(d);
            }
        }
    }

    if (dirty.empty()) return plan;

    // Build subgraph adjacency and in-degrees restricted to dirty formula nodes
    std::unordered_map<FullCellKey, int, FullCellKeyHash> in_deg;
    std::unordered_map<FullCellKey, std::vector<FullCellKey>, FullCellKeyHash> adj;
    for (const auto& node : dirty) {
        in_deg[node] = 0;
    }

    for (const auto& node : dirty) {
        std::vector<FullCellKey> direct;
        collect_direct_dependents(node, direct);
        std::sort(direct.begin(), direct.end());
        direct.erase(std::unique(direct.begin(), direct.end()), direct.end());
        for (const auto& dep : direct) {
            if (dirty.find(dep) != dirty.end()) {
                adj[node].push_back(dep);
                in_deg[dep] += 1;
            }
        }
    }

    std::vector<FullCellKey> current_level;
    for (const auto& [node, deg] : in_deg) {
        if (deg == 0) current_level.push_back(node);
    }

    size_t visited = 0;
    while (!current_level.empty()) {
        std::sort(current_level.begin(), current_level.end());
        plan.levels.push_back(current_level);
        visited += current_level.size();

        std::vector<FullCellKey> next_level;
        for (const auto& u : current_level) {
            auto ait = adj.find(u);
            if (ait == adj.end()) continue;
            for (const auto& v : ait->second) {
                if (--in_deg[v] == 0) {
                    next_level.push_back(v);
                }
            }
        }
        current_level = std::move(next_level);
    }

    if (visited < dirty.size()) {
        // Nodes with in_deg > 0 belong to or lie downstream of a cycle
        for (const auto& [node, deg] : in_deg) {
            if (deg > 0) plan.cycle_nodes.push_back(node);
        }
        std::sort(plan.cycle_nodes.begin(), plan.cycle_nodes.end());

        // Find one explicit cycle path via DFS
        std::unordered_map<FullCellKey, int, FullCellKeyHash> color; // 0=unvisited,1=visiting,2=done
        std::vector<FullCellKey> stack;
        std::function<bool(const FullCellKey&)> dfs = [&](const FullCellKey& u) -> bool {
            color[u] = 1;
            stack.push_back(u);
            if (auto ait = adj.find(u); ait != adj.end()) {
                for (const auto& v : ait->second) {
                    if (in_deg[v] <= 0) continue;
                    if (color[v] == 1) {
                        auto pos = std::find(stack.begin(), stack.end(), v);
                        std::vector<FullCellKey> cyc(pos, stack.end());
                        cyc.push_back(v);
                        plan.cycle_paths.push_back(std::move(cyc));
                        return true;
                    }
                    if (color[v] == 0 && dfs(v)) return true;
                }
            }
            stack.pop_back();
            color[u] = 2;
            return false;
        };
        for (const auto& cn : plan.cycle_nodes) {
            if (color[cn] == 0 && dfs(cn)) break;
        }
    }

    return plan;
}

void DependencyGraph::recalculate_parallel(
    const std::vector<FullCellKey>& changed_cells,
    const std::function<CellValue(const FullCellKey&)>& evaluator,
    const std::function<void(const FullCellKey&, const CellValue&)>& applier,
    ThreadPool& pool) const {
    RecalcPlan plan = collect_dirty_and_plan(changed_cells);

    for (const auto& level : plan.levels) {
        if (level.size() == 1 || pool.worker_count() <= 1) {
            for (const auto& node : level) {
                applier(node, evaluator(node));
            }
        } else {
            std::vector<std::future<CellValue>> futs;
            futs.reserve(level.size());
            for (const auto& node : level) {
                futs.push_back(pool.enqueue([&, node]() { return evaluator(node); }));
            }
            // Wait for the whole wavefront before writing any result: the applier mutates column
            // caches (and may add columns for a spill) that workers are still reading.
            std::vector<CellValue> values;
            values.reserve(level.size());
            for (auto& f : futs) values.push_back(f.get());
            for (size_t i = 0; i < level.size(); ++i) {
                applier(level[i], values[i]);
            }
        }
    }

    for (const auto& cnode : plan.cycle_nodes) {
        applier(cnode, CellValue::from_error(ErrorCode::Cycle));
    }
}

DagInspection DependencyGraph::inspect_node(const FullCellKey& center, int max_depth) const {
    DagInspection insp;
    insp.center = center;

    std::unordered_set<FullCellKey, FullCellKeyHash> node_set;
    node_set.insert(center);

    // Traverse upstream (precedents)
    {
        std::queue<std::pair<FullCellKey, int>> q;
        std::unordered_set<FullCellKey, FullCellKeyHash> seen{center};
        q.push({center, 0});
        while (!q.empty()) {
            auto [cur, depth] = q.front();
            q.pop();
            if (depth >= max_depth) continue;
            auto fit = forward_point_.find(cur);
            if (fit == forward_point_.end()) continue;
            for (const auto& p : fit->second.points) {
                node_set.insert(p);
                insp.edges.push_back({p, cur, false, ""});
                if (seen.insert(p).second) q.push({p, depth + 1});
            }
            for (const auto& r : fit->second.ranges) {
                FullCellKey rep{r.sheet, CellCoord{r.r0, r.col}};
                std::string rng_lbl = CellCoord{r.r0, r.col}.to_a1() + ":" + CellCoord{r.r1, r.col}.to_a1();
                node_set.insert(rep);
                insp.edges.push_back({rep, cur, true, rng_lbl});
            }
        }
    }

    // Traverse downstream (dependents)
    {
        std::queue<std::pair<FullCellKey, int>> q;
        std::unordered_set<FullCellKey, FullCellKeyHash> seen{center};
        q.push({center, 0});
        while (!q.empty()) {
            auto [cur, depth] = q.front();
            q.pop();
            if (depth >= max_depth) continue;
            std::vector<FullCellKey> direct;
            collect_direct_dependents(cur, direct);
            std::sort(direct.begin(), direct.end());
            direct.erase(std::unique(direct.begin(), direct.end()), direct.end());
            for (const auto& d : direct) {
                node_set.insert(d);
                insp.edges.push_back({cur, d, false, ""});
                if (seen.insert(d).second) q.push({d, depth + 1});
            }
        }
    }

    insp.nodes.assign(node_set.begin(), node_set.end());
    std::sort(insp.nodes.begin(), insp.nodes.end());

    // Check cycle reachability from center
    RecalcPlan plan = collect_dirty_and_plan({center});
    if (!plan.cycle_nodes.empty()) {
        insp.has_cycle = true;
        if (!plan.cycle_paths.empty()) {
            insp.cycle_path = plan.cycle_paths.front();
        }
    }
    return insp;
}

size_t DependencyGraph::edge_count() const noexcept {
    size_t count = 0;
    for (const auto& [_, deps] : forward_point_) {
        count += deps.points.size() + deps.ranges.size();
    }
    return count;
}

} // namespace aegis
