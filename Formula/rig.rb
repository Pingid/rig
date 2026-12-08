class Rig < Formula
  desc "Work with your servers over SSH through short aliases"
  homepage "https://github.com/Pingid/rig"
  url "https://github.com/Pingid/rig/releases/download/v0.0.2/rig-0.0.2.tar.gz"
  sha256 "84523e1159aa4a0fe7203259307cd7392aa2c9b653456952c78b80c1845be6e8"
  license "MIT"
  version "0.0.2"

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
