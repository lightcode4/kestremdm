cask "kestremdm" do
  arch arm: "aarch64", intel: "x64"

  version "0.4.0"
  sha256 arm:   "2d41a14e11f4714db69e7ec74761315f4df3fb988582cb369dd8096a3a250e76",
         intel: "2fa891d803e1d228a9deb51d68915ac1c6741d07d01c8594b04d31aa02168898"

  url "https://github.com/lightcode4/kestremdm/releases/download/v#{version}/KestremDM_#{version}_#{arch}.dmg"
  name "KestremDM"
  desc "Cross-platform download manager with segmented, resumable, verified transfers"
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
