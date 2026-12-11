import SwiftUI

/// Official Phosphor Icons Regular v2.1.1 codepoints shared identically across Desktop, Android, and iOS.
enum PhIcon: String {
    case grid = "\u{E464}"
    case radio = "\u{E0F2}"
    case terminal = "\u{EAE8}"
    case settings = "\u{E272}"
    case monitor = "\u{E32E}"
    case desktop = "\u{E560}"
    case laptop = "\u{E586}"
    case shield = "\u{E40C}"
    case sliders = "\u{E434}"
    case volume = "\u{E44A}"
    case volumeOff = "\u{E45A}"
    case eyeOff = "\u{E224}"
    case network = "\u{EB5A}"
    case arrowsLR = "\u{E0A0}"
    case folder = "\u{E25A}"
    case plus = "\u{E3D4}"
    case plusCircle = "\u{E3D6}"
    case sun = "\u{E472}"
    case moon = "\u{E330}"
    case maximize = "\u{E0A2}"
    case close = "\u{E4F6}"
    case sparkles = "\u{E6A2}"
    case search = "\u{E30C}"
    case refresh = "\u{E094}"
    case copy = "\u{E1CA}"
    case power = "\u{E3DA}"
    case arrowLeft = "\u{E058}"
    case trash = "\u{E4A6}"
    case pencil = "\u{E3B4}"
    case play = "\u{E3D0}"
    case stop = "\u{E46C}"
    case wifi = "\u{E4EA}"
    case clockHistory = "\u{E1A0}"
    case dotsThree = "\u{E1FE}"
    case checkCircle = "\u{E184}"
    case warningCircle = "\u{E4E2}"
    case info = "\u{E2CE}"
    case caretRight = "\u{E13A}"
    case link = "\u{E2E2}"
    case globe = "\u{E288}"
    case lock = "\u{E308}"
    case plug = "\u{E946}"
    case arrowRight = "\u{E06C}"
    case file = "\u{E230}"
    case upload = "\u{E4C0}"
    case download = "\u{E20C}"
    case house = "\u{E2C2}"
    case folderPlus = "\u{E258}"
}

struct PhosphorIconView: View {
    let icon: PhIcon
    let color: Color
    var size: CGFloat = 18

    var body: some View {
        Text(icon.rawValue)
            .font(.custom("Phosphor", size: size))
            .foregroundColor(color)
            .fixedSize()
    }
}
