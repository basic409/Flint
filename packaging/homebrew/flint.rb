class Flint < Formula
  desc "Flint command-line client and daemon"
  homepage "https://github.com/basic409/Flint"
  version "{{VERSION}}"
  license "MIT"

  on_macos do
    depends_on arch: :arm64
    url "https://github.com/basic409/Flint/releases/download/v{{VERSION}}/Flint-v{{VERSION}}-macos-arm64-cli.tar.gz"
    sha256 "{{MACOS_CLI_SHA256}}"
  end

  on_linux do
    depends_on arch: :x86_64
    url "https://github.com/basic409/Flint/releases/download/v{{VERSION}}/Flint-v{{VERSION}}-linux-x86_64-cli.tar.gz"
    sha256 "{{LINUX_CLI_SHA256}}"
  end

  def install
    bin.install "bin/flint", "bin/flint-daemon"
  end

  test do
    assert_predicate bin/"flint", :executable?
    assert_predicate bin/"flint-daemon", :executable?
  end
end
