#include <chrono>
#include <iostream>
#include <thread>

int main() {
    std::cout << "LOOP_START" << std::endl;
    while (true) {
        std::this_thread::sleep_for(std::chrono::milliseconds(100));
    }
    return 0;
}
