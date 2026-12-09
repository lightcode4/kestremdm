cask "kestremdm" do
  arch arm: "aarch64", intel: "x64"

  version "0.3.0"
  sha256 :no_check

  url "https://github.com/lightcode4/kestremdm/releases/download/v#{version}/KestremDM_#{version}_#{arch}.dmg"
  name "KestremDM"
  desc "Cross-platform Telemetry Pro Internet Download Manager built in Rust"
  homepage "https://lightcode4.github.io/kestremdm/"

  livecheck do
    url :url
    strategy :github_latest
  end

  app "KestremDM.app"

  zap trash: [
    "~/Library/Application Support/kestremdm",
    "~/Library/Caches/dev.kestremdm.desktop",
  ]
end
