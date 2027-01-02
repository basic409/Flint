#include "clipboard_png.h"

#include <cstring>

namespace {

// Match the composer byte limit and the Windows clipboard dimension limits.
constexpr std::size_t kMaxBytes = 10 * 1024 * 1024;
constexpr std::uint32_t kMaxEdge = 16384;
constexpr std::uint32_t kMaxPixels = 16 * 1024 * 1024;
constexpr char kInvalid[] = "clipboard_invalid";

std::uint32_t ReadBigEndian(const std::uint8_t* p) {
  return (std::uint32_t{p[0]} << 24) | (std::uint32_t{p[1]} << 16) |
         (std::uint32_t{p[2]} << 8) | p[3];
}

}  // namespace

const char* CheckClipboardPng(const std::uint8_t* bytes, std::size_t size) {
  if (size > kMaxBytes) return "clipboard_size";
  constexpr std::uint8_t header[] = {
      137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 'I', 'H', 'D', 'R'};
  if (!bytes || size < 33 || std::memcmp(bytes, header, sizeof(header)) != 0) {
    return kInvalid;
  }
  const auto width = ReadBigEndian(bytes + 16);
  const auto height = ReadBigEndian(bytes + 20);
  if (!width || !height || bytes[26] || bytes[27] || bytes[28] > 1) {
    return kInvalid;
  }
  if (width > kMaxEdge || height > kMaxEdge || width * height > kMaxPixels) {
    return "clipboard_pixels";
  }

  // GTK gives the exact selection length. Require a complete image, with no
  // trailing payload. Check boundaries before advancing past each chunk CRC.
  bool has_data = false;
  for (std::size_t offset = 33; size - offset >= 12;) {
    const auto* chunk = bytes + offset;
    const auto length = ReadBigEndian(chunk);
    if (length > size - offset - 12) return kInvalid;
    offset += 12 + length;
    if (std::memcmp(chunk + 4, "IDAT", 4) == 0 && length) has_data = true;
    if (std::memcmp(chunk + 4, "IEND", 4) == 0) {
      if (!has_data || length || offset != size ||
          ReadBigEndian(chunk + 8) != 0xae426082) {
        return kInvalid;
      }
      return nullptr;
    }
  }
  return kInvalid;
}
