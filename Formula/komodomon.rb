class Komodomon < Formula
  desc "Apple Silicon performance, thermal, power, and fan monitor TUI"
  homepage "https://github.com/palmachris7/komodomon"
  # Release tarballs: create a GitHub release (e.g. v0.1.0) and fill the hashes:
  #   curl -sL <url> | shasum -a 256
  url "https://github.com/palmachris7/komodomon/archive/refs/tags/v0.1.0.tar.gz"
  sha256 "12986c0c555e6889118a2496839dc6500837f293a26d6b65b5737c63674f7444"
  license "MIT"
  depends_on :macos

  # Apple Silicon: prebuilt binary from GitHub Release (no compiling needed).
  on_arm do
    url "https://github.com/palmachris7/komodomon/releases/download/v0.1.0/komodomon-v0.1.0-arm64.tar.gz"
    sha256 "50296339d641e984f2569d475d29cc5dbb0bc32983b678dd2239de1f48909fde"
  end

  on_intel do
    depends_on "rust" => :build
  end

  def install
    if Hardware::CPU.arm?
      bin.install "komodomon"
    else
      system "cargo", "install", *std_cargo_args
    end
  end

  test do
    assert_match "komodomon", shell_output("#{bin}/komodomon --version")
  end
end
