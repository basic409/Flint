#include "clipboard_png.h"

#include <cstdlib>
#include <cstring>
#include <iostream>
#include <vector>

namespace {

using Bytes = std::vector<std::uint8_t>;

void Expect(const char* scenario, const Bytes& bytes, const char* expected) {
  const char* actual = CheckClipboardPng(bytes.data(), bytes.size());
  if (actual == expected ||
      (actual && expected && std::strcmp(actual, expected) == 0)) {
    return;
  }
  std::cerr << scenario << ": expected " << (expected ? expected : "success")
            << ", got " << (actual ? actual : "success") << '\n';
  std::exit(EXIT_FAILURE);
}

}  // namespace

int main() {
  // Same transparent 1x1 PNG as the Flutter clipboard paste tests.
  const Bytes png = {
      137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82,
      0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 31, 21, 196, 137,
      0, 0, 0, 10, 73, 68, 65, 84, 120, 156, 99, 0, 1, 0, 0, 5, 0,
      1, 13, 10, 45, 180, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130};
  Expect("PNG", png, nullptr);
  for (std::size_t n = 0; n < png.size(); ++n) {
    Expect("truncated", Bytes(png.begin(), png.begin() + n),
           "clipboard_invalid");
  }
  auto input = png;
  input[0] = 0;
  Expect("wrong signature", input, "clipboard_invalid");
  for (const auto index : {26, 27, 28}) {
    input = png;
    input[index] = 2;
    Expect("unsupported IHDR method", input, "clipboard_invalid");
  }
  input = png;
  input[19] = 0;
  Expect("zero width", input, "clipboard_invalid");
  input = png;
  input[23] = 0;
  Expect("zero height", input, "clipboard_invalid");
  input = png;
  input[18] = 64;
  input[19] = 1;
  Expect("edge over 16384", input, "clipboard_pixels");
  input[18] = 16;
  input[22] = 16;
  Expect("over 16 megapixels", input, "clipboard_pixels");
  input = png;
  input[33] = 255;
  Expect("out-of-bounds chunk", input, "clipboard_invalid");
  input = png;
  input[37] = 'X';
  Expect("missing image data", input, "clipboard_invalid");
  input = png;
  input.back() ^= 1;
  Expect("invalid IEND checksum", input, "clipboard_invalid");
  input = png;
  input.push_back(0);
  Expect("trailing data", input, "clipboard_invalid");
  input.resize(10 * 1024 * 1024 + 1);
  Expect("over 10 MiB", input, "clipboard_size");
}
