# Homebrew Cask template for the Flint arm64 desktop app and CLI resource.
cask "flint" do
  version "{{VERSION}}"
  sha256 "{{SHA256}}"

  url "https://github.com/basic409/Flint/releases/download/v#{version}/flint-#{version}-macos-arm64.dmg"
  name "Flint"
  desc "Local-first AI coding workbench"
  homepage "https://github.com/basic409/Flint"

  app "Flint.app"

  # The resource supplies the matching arm64 CLI archive for users who need
  # the command-line client alongside the desktop application.
  resource "flint-cli" do
    url "https://github.com/basic409/Flint/releases/download/v#{version}/Flint-v#{version}-macos-arm64-cli.tar.gz"
    sha256 "{{CLI_SHA256}}"
  end
end
