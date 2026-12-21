class Rig < Formula
  desc "Work with your servers over SSH through short aliases"
  homepage "https://github.com/Pingid/rig"
  url "https://github.com/Pingid/rig/releases/download/v0.0.2/rig-0.0.2.tar.gz"
  sha256 "d6ddc57fce206c2e02657f965457ddd68d34d03850d99c9ea6f1f6ba51a341ed"
  license "MIT"
  version "0.0.2"

  depends_on "rust" => :build

  def install
    system "cargo", "install", *std_cargo_args
    # rig generates its completions dynamically (`COMPLETE=<shell> rig`), which
    # is exactly what Homebrew's `:clap` format drives.
    generate_completions_from_executable(bin/"rig", shell_parameter_format: :clap)
  end

  test do
    # Needs no configuration and no network.
    assert_match version.to_s, shell_output("#{bin}/rig --version")
    assert_match "alias", shell_output("#{bin}/rig --help")
  end
end
