class Rig < Formula
  desc "Work with your servers over SSH through short aliases"
  homepage "https://github.com/Pingid/rig"
  url "https://github.com/Pingid/rig/releases/download/v0.1.0/rig-0.1.0.tar.gz"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"
  license "MIT"
  version "0.1.0"

  depends_on "rust" => :build

  def install
    system "cargo", "install", *std_cargo_args
  end

  test do
    # Needs no configuration and no network.
    assert_match version.to_s, shell_output("#{bin}/rig --version")
    assert_match "alias", shell_output("#{bin}/rig --help")
  end
end
