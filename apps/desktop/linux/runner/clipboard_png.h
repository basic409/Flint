#ifndef FLINT_RUNNER_CLIPBOARD_PNG_H_
#define FLINT_RUNNER_CLIPBOARD_PNG_H_

#include <cstddef>
#include <cstdint>

// Check the PNG envelope before copying a selection across the platform
// channel. Returns a Dart error code, or nullptr for a bounded PNG.
const char* CheckClipboardPng(const std::uint8_t* bytes, std::size_t size);

#endif  // FLINT_RUNNER_CLIPBOARD_PNG_H_
