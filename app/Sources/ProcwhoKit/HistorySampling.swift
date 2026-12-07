import Foundation

/// When the app records a process history sample (`procwho sample`). Worktree readiness needs
/// a day of history with no gap over an hour, so samples continue while the panel is closed
/// and the display sleeps; only low battery pauses them.
public enum HistorySampling {
    public static let interval = 60.0
    public static let lowBatteryPercent = 20
    /// Seconds before trying again after a sample was skipped because another snapshot was
    /// running. Much shorter than `interval`, so a status refresh on the same minute cannot
    /// keep pushing every sample out.
    public static let skipRetry = 5.0

    /// Whether a sample should start now. `batteryPercent` is the charge when on battery,
    /// nil on AC power.
    public static func isDue(enabled: Bool, lastAttempt: Date?, now: Date, batteryPercent: Int? = nil) -> Bool {
        guard enabled else { return false }
        if let batteryPercent, batteryPercent < lowBatteryPercent { return false }
        guard let lastAttempt else { return true }
        return now.timeIntervalSince(lastAttempt) >= interval - 0.5
    }

    /// Seconds to sleep before checking again: until the next sample is due, at least 1 s.
    public static func wait(lastAttempt: Date?, now: Date) -> Double {
        guard let lastAttempt else { return interval }
        return min(interval, max(1, interval - now.timeIntervalSince(lastAttempt)))
    }
}
