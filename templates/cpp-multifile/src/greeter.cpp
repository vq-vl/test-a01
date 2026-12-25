#include "greeter.hpp"

namespace codenova_demo {

std::string make_greeting(std::string_view name) {
    std::string result = "Hello, ";
    if (name.empty()) {
        result += "CodeNova";
    } else {
        result += name;
    }
    result += "! (multi-file C++20 project)";
    return result;
}

int add_numbers(int a, int b) {
    return a + b;
}

}  // namespace codenova_demo
