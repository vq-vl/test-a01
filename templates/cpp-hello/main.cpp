#include <iostream>
#include <numeric>
#include <string>
#include <vector>

int main(int argc, char* argv[]) {
    std::string target = "World";
    if (argc > 1) {
        target = argv[1];
    }

    std::cout << "Hello from CodeNova, " << target << "!\n";

    std::vector<int> values{1, 2, 3, 4, 5};
    const int sum = std::accumulate(values.begin(), values.end(), 0);
    std::cout << "Sample C++20 sum(1..5) = " << sum << '\n';

    return 0;
}
