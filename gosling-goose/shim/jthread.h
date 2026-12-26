// Included before each of Goose's sources on a Mac: Apple's C++ library has std::jthread since Xcode 26 only.
// Goose uses no more of it than that it joins.
#pragma once
#include <thread>
#include <version>
#ifndef __cpp_lib_jthread
namespace std {
struct jthread : thread {
    using thread::thread;
    jthread(jthread &&) = default;
    ~jthread() {
        if (joinable()) join();
    }
};
}
#endif
