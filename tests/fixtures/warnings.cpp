#include <iostream>

int compute(int x) {
    int unused_var = 42;
    if (x > 0) {
        return x;
    }
    return 0;
}

int main() {
    std::cout << compute(7) << std::endl;
    return 0;
}
