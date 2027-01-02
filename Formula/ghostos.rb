class Ghostos < Formula
  desc "Checkpoint and rewind AI agent workspaces"
  homepage "https://github.com/nhanlt2007/GhostOS"
  url "https://github.com/nhanlt2007/GhostOS.git", tag: "v1.0.0"
  license "MIT"
  depends_on "rust" => :build

  def install
    system "cargo", "install", *std_cargo_args(path: "crates/ghost-cli")
  end

  test do
    assert_match "SHA-256 verified", shell_output("#{bin}/ghost demo")
  end
end
