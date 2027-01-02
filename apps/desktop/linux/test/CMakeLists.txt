# Standalone host tests. These do not require GTK or a Flutter engine.
cmake_minimum_required(VERSION 3.13)
project(flint_linux_runner_tests LANGUAGES CXX)
enable_testing()

add_executable(clipboard_png_test
  clipboard_png_test.cc
  ../runner/clipboard_png.cc
)
target_compile_features(clipboard_png_test PRIVATE cxx_std_14)
target_include_directories(clipboard_png_test PRIVATE ../runner)
if(MSVC)
  target_compile_options(clipboard_png_test PRIVATE /W4 /WX)
else()
  target_compile_options(clipboard_png_test PRIVATE -Wall -Wextra -Werror)
endif()
add_test(NAME clipboard_png COMMAND clipboard_png_test)

find_package(Python3 REQUIRED COMPONENTS Interpreter)
add_test(NAME runner_contract
  COMMAND Python3::Interpreter "${CMAKE_CURRENT_SOURCE_DIR}/check_runner.py")
