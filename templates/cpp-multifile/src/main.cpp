#include "greeter.hpp"

#include <iostream>
#include <string_view>

int main(int argc, char* argv[]) {
    const std::string_view name = (argc > 1) ? argv[1] : "Developer";
    std::cout << codenova_demo::make_greeting(name) << '\n';
    std::cout << "add_numbers(19, 23) = " << codenova_demo::add_numbers(19, 23) << '\n';
    return 0;
}
