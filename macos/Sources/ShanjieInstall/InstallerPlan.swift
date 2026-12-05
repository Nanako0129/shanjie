import Foundation

/// docs/spec/install-and-update.md §5.3, §5.4: what the installer offers, from the installed and
/// the bundled version. Pure, so it is unit tested; nothing here touches the system.
public enum InstallerPlan: Equatable, Sendable {
    /// Nothing installed (or no readable version): copy, then enable.
    case install
    /// An older version is installed: copy, then enable.
    case update
    /// The same version is installed (e.g. reopened after a log out): enable and check only. A
    /// full reinstall stays available as a secondary action, because rerunning install-ime.sh keeps
    /// the current copy as the previous version and drops the real previous one.
    case enableSame
    /// A newer version is installed: never downgrade, enable and check only.
    case enableNewer

    public static func decide(installed: String?, bundled: String) -> InstallerPlan {
        guard let installed, !installed.isEmpty else { return .install }
        switch installed.compare(bundled, options: .numeric) {
        case .orderedAscending: return .update
        case .orderedSame: return .enableSame
        case .orderedDescending: return .enableNewer
        }
    }

    /// The shipping bundle ID, the only one the installer installs.
    public static let shippingBundleID = "com.nyanako.inputmethod.shanjie"

    /// The bundled input-method archive basename (without `.zip`) inside
    /// `安裝善解輸入法.app/Contents/Resources/` (docs/spec/install-and-update.md §5.2).
    public static func bundledZipBaseName(version: String) -> String {
        "bopomola-\(version)-macos"
    }
}

/// docs/spec/install-and-update.md §5.3: the two options on the welcome screen.
public enum InstallChoice: Equatable, Sendable {
    /// /Library/Input Methods, root-owned, put there by the root stage (docs/spec/install-and-update.md §5.6).
    case thisMac
    /// ~/Library/Input Methods, the path before docs/spec/install-and-update.md.
    case accountOnly
}

/// docs/spec/install-and-update.md §5.3, §5.8: the decision table. Pure, unit tested row by row.
public struct InstallDecision: Equatable, Sendable {
    public enum Action: Equatable, Sendable {
        /// The root stage puts the bundled copy into /Library (none there, an older one, or a reinstall).
        case copyToSystem
        /// /Library holds the same version: enable only; the secondary action is `reinstallSystem`.
        case enableSystemSame
        /// /Library holds a newer version: enable only, never downgrade.
        case enableSystemNewer
        /// /Library holds the same or a newer version and the account layer a copy: only the user
        /// stage (the account copy moves away), no root stage and no password.
        case moveToSystem
        /// The account layer, as before docs/spec/install-and-update.md, with the plan from the account copy.
        case account(InstallerPlan)
        /// "My Account Only" while /Library holds a copy: stop and change nothing.
        case blocked
        /// "This Mac" while the account layer holds a version newer than the bundled one: never
        /// downgrade; stop and change nothing (that version's installer can install it for this Mac).
        case accountNewer
    }

    public var action: Action
    /// The user stage moves the account-layer copy (and the legacy shanjie.app) to .shanjie-previous;
    /// the installer says so while it runs.
    public var movesAccountCopy: Bool
    /// The location changed: registration is forced (`Registration.decide(moved:)`) and the last
    /// screen asks for a log out (`InstallerFlow.next(after:moved:firstInstall:)`).
    public var moved: Bool
    /// A "This Mac" install where the system had no copy before (no account copy, `listedBeforeCopy` false at the welcome screen): after
    /// the log out the user still adds it in System Settings. A move keeps the
    /// system's listing, so it only logs out.
    public var firstInstall: Bool

    public init(action: Action, movesAccountCopy: Bool = false, moved: Bool = false, firstInstall: Bool = false) {
        self.action = action
        self.movesAccountCopy = movesAccountCopy
        self.moved = moved
        self.firstInstall = firstInstall
    }

    /// The secondary action of `enableSystemSame`: the row "older, no account copy".
    public static let reinstallSystem = InstallDecision(action: .copyToSystem)

    /// `system`: the version of /Library's copy (nil: none; "" when one is there but its version
    /// cannot be read). `accountCopy`: whether the account layer
    /// holds the shipping-ID copy under either name; `account`: the version of its 善解輸入法.app.
    /// `listedBeforeCopy`: whether the system had the shipping ID before (`Registration.listedOrEnabled`: TIS lists its input mode,
    /// or the user's enabled list still has it), read once at the welcome screen before anything was copied (docs/spec/install-and-update.md §5.3:
    /// `Registration.run`'s own read comes after the copy and may already see the bundle just put in place). A stale enabled entry
    /// counts on purpose: with one, the "add it in System Settings" path ends with an entry the user must remove and add again.
    public static func decide(choice: InstallChoice, system: String?, accountCopy: Bool, account: String?,
                              bundled: String, listedBeforeCopy: Bool) -> InstallDecision {
        // A /Library copy whose version cannot be read is there all the same: same location, taken
        // as older (the root stage then refuses to replace it, since it cannot compare the versions).
        let systemPlan = system == "" ? .update : InstallerPlan.decide(installed: system, bundled: bundled)
        switch choice {
        case .thisMac:
            // Never downgrade: moving a newer account copy
            // aside to install the older bundled one would be one.
            if accountCopy, InstallerPlan.decide(installed: account, bundled: bundled) == .enableNewer {
                return InstallDecision(action: .accountNewer)
            }
            switch systemPlan {
            case .install:
                return InstallDecision(action: .copyToSystem, movesAccountCopy: accountCopy, moved: true,
                                       firstInstall: !accountCopy && !listedBeforeCopy)
            case .update:
                return InstallDecision(action: .copyToSystem, movesAccountCopy: accountCopy, moved: accountCopy)
            case .enableSame, .enableNewer:
                if accountCopy { return InstallDecision(action: .moveToSystem, movesAccountCopy: true, moved: true) }
                return InstallDecision(action: systemPlan == .enableSame ? .enableSystemSame : .enableSystemNewer)
            }
        case .accountOnly:
            // Any copy in /Library blocks, also one whose version cannot be read ("").
            if system != nil { return InstallDecision(action: .blocked) }
            // The reverse move: installed in /Library before, removed per the uninstall steps (site/install.html), still in the enabled list.
            if !accountCopy && listedBeforeCopy { return InstallDecision(action: .account(.install), moved: true) }
            return InstallDecision(action: .account(InstallerPlan.decide(installed: account, bundled: bundled)))
        }
    }
}
