class Komodomon < Formula
  desc "Apple Silicon performance, thermal, power, and fan monitor TUI"
  homepage "https://github.com/palmachris7/komodomon"
  # Release tarballs: create a GitHub release (e.g. v0.1.0) and fill the hashes:
  #   curl -sL <url> | shasum -a 256
  url "https://github.com/palmachris7/komodomon/archive/refs/tags/v0.1.2.tar.gz"
  sha256 "7f9c34004845eb88d60012ad2ad54c1eb121ebdc48a004abf90ffbba721aae13"
  license "MIT"
  depends_on :macos

  # Apple Silicon: prebuilt binary from GitHub Release (no compiling needed).
  on_arm do
    url "https://github.com/palmachris7/komodomon/releases/download/v0.1.2/komodomon-v0.1.2-arm64.tar.gz"
    sha256 "6fa2dcc61dd33167d88a4aac7e04460a35c7384612ad88df4a08c1798833aa36"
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
