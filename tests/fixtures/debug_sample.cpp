#include <iostream>
#include <vector>

int sum_values(const std::vector<int>& values) {
    int total = 0;
    for (int v : values) {
        total += v;
    }
    return total;
}

int main() {
    std::vector<int> nums = {2, 4, 6, 8};
    int result = sum_values(nums);
    std::cout << "SUM=" << result << std::endl;
    return 0;
}
