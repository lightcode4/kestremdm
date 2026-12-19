cask "kestremdm" do
  arch arm: "aarch64", intel: "x64"

  version "0.3.0"
  sha256 arm:   "e5428e88661cfbab89802864c8da989703893ff935089f0ec773cae447ebdd2d",
         intel: "cafa18b2a8e06f31d5f90c1bf862f2efb28f23bda0fdb1a485da843f43049ba0"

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
