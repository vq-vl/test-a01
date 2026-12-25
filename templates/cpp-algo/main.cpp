#include <cstdint>
#include <iostream>
#include <limits>
#include <queue>
#include <utility>
#include <vector>

namespace {

using i64 = std::int64_t;
constexpr i64 kInf = std::numeric_limits<i64>::max() / 4;

struct Edge {
    int to;
    i64 weight;
};

std::vector<i64> dijkstra(int n, int start, const std::vector<std::vector<Edge>>& adj) {
    std::vector<i64> dist(n, kInf);
    using State = std::pair<i64, int>;
    std::priority_queue<State, std::vector<State>, std::greater<State>> pq;

    dist[start] = 0;
    pq.push({0, start});

    while (!pq.empty()) {
        const auto [d, u] = pq.top();
        pq.pop();
        if (d != dist[u]) {
            continue;
        }
        for (const Edge& e : adj[u]) {
            if (e.weight < 0) {
                continue;
            }
            if (d + e.weight < dist[e.to]) {
                dist[e.to] = d + e.weight;
                pq.push({dist[e.to], e.to});
            }
        }
    }
    return dist;
}

std::vector<int> bfs_hops(int n, int start, const std::vector<std::vector<Edge>>& adj) {
    std::vector<int> hops(n, -1);
    std::queue<int> q;
    hops[start] = 0;
    q.push(start);

    while (!q.empty()) {
        const int u = q.front();
        q.pop();
        for (const Edge& e : adj[u]) {
            if (hops[e.to] == -1) {
                hops[e.to] = hops[u] + 1;
                q.push(e.to);
            }
        }
    }
    return hops;
}

}  // namespace

int main() {
    std::ios::sync_with_stdio(false);
    std::cin.tie(nullptr);

    int n = 0;
    int m = 0;
    int start = 0;
    std::vector<std::vector<Edge>> adj;
    bool used_demo = false;

    if (std::cin >> n >> m >> start) {
        if (n <= 0 || start < 0 || start >= n) {
            std::cerr << "Invalid input: expected n > 0 and 0 <= start < n.\n";
            return 1;
        }
        adj.assign(n, {});
        for (int i = 0; i < m; ++i) {
            int u = 0;
            int v = 0;
            i64 w = 0;
            if (!(std::cin >> u >> v >> w)) {
                break;
            }
            if (u >= 0 && u < n && v >= 0 && v < n && w >= 0) {
                adj[u].push_back({v, w});
                adj[v].push_back({u, w});
            }
        }
    } else {
        // Default demo graph when run with empty stdin.
        used_demo = true;
        n = 5;
        start = 0;
        adj.assign(n, {});
        const std::vector<std::pair<std::pair<int, int>, i64>> demo_edges = {
            {{0, 1}, 4},
            {{0, 2}, 1},
            {{2, 1}, 2},
            {{1, 3}, 1},
            {{2, 3}, 5},
            {{3, 4}, 3},
        };
        for (const auto& [uv, w] : demo_edges) {
            adj[uv.first].push_back({uv.second, w});
            adj[uv.second].push_back({uv.first, w});
        }
    }

    const std::vector<i64> dist = dijkstra(n, start, adj);
    const std::vector<int> hops = bfs_hops(n, start, adj);

    if (used_demo) {
        std::cout << "CodeNova C++20 Algorithm Demo (pass sample_input.txt via Run I/O stdin for custom graphs)\n";
    }
    std::cout << "Dijkstra shortest distances from node " << start << ":\n";
    for (int i = 0; i < n; ++i) {
        std::cout << "  node " << i << ": dist=";
        if (dist[i] >= kInf) {
            std::cout << "INF";
        } else {
            std::cout << dist[i];
        }
        std::cout << ", bfs_hops=" << hops[i] << '\n';
    }

    return 0;
}
