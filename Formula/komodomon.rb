class Komodomon < Formula
  desc "Apple Silicon performance, thermal, power, and fan monitor TUI"
  homepage "https://github.com/palmachris7/komodomon"
  # Release tarballs: create a GitHub release (e.g. v0.1.0) and fill the hashes:
  #   curl -sL <url> | shasum -a 256
  url "https://github.com/palmachris7/komodomon/archive/refs/tags/v0.1.1.tar.gz"
  sha256 "2e059aaec1f666269947d8b7b77833f1ebb65f493f81026ab225e3347e053a90"
  license "MIT"
  depends_on :macos

  # Apple Silicon: prebuilt binary from GitHub Release (no compiling needed).
  on_arm do
    url "https://github.com/palmachris7/komodomon/releases/download/v0.1.1/komodomon-v0.1.1-arm64.tar.gz"
    sha256 "06e2480610101b78d26e8db534ff2b65a5a0af62843bd3af04f37971e2cc3fe6"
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
