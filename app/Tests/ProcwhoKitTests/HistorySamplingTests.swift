import Foundation
import Testing
@testable import ProcwhoKit

@Suite @MainActor struct HistorySettingTests {
    @Test func recordingHistoryFollowsWorktreeDetectionUnlessSet() {
        #expect(!AppSettings().recordsHistory(worktreesEnabled: false))
        #expect(AppSettings().recordsHistory(worktreesEnabled: true))
        var off = AppSettings()
        off.recordHistory = false
        #expect(!off.recordsHistory(worktreesEnabled: true))
        var on = AppSettings()
        on.recordHistory = true
        #expect(on.recordsHistory(worktreesEnabled: false))
    }

    @Test func settingsSavedBeforeTheToggleKeepTheirValuesAndFollowDetection() throws {
        let name = "dev.procwho.app.tests.\(UUID())"
        let defaults = try #require(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        var legacy = AppSettings()
        legacy.staleDays = 12
        let data = try JSONEncoder().encode(legacy)
        #expect(!String(decoding: data, as: UTF8.self).contains("recordHistory"))
        defaults.set(data, forKey: SettingsStore.storageKey)
        let store = SettingsStore(defaults: defaults)
        #expect(store.value.staleDays == 12)
        #expect(!store.value.recordsHistory(worktreesEnabled: false))
        #expect(store.value.recordsHistory(worktreesEnabled: true))
        store.value.recordHistory = false
        #expect(!SettingsStore(defaults: defaults).value.recordsHistory(worktreesEnabled: true))
        store.reset()
        #expect(SettingsStore(defaults: defaults).value.recordsHistory(worktreesEnabled: true))
        #expect(!SettingsStore(defaults: defaults).value.recordsHistory(worktreesEnabled: false))
    }
}

@Suite struct HistoryScheduleTests {
    let now = Date(timeIntervalSince1970: 1_800_000_000)

    @Test func firstSampleIsDueAtOnceThenEveryMinute() {
        #expect(HistorySampling.isDue(enabled: true, lastAttempt: nil, now: now))
        #expect(!HistorySampling.isDue(enabled: true, lastAttempt: now.addingTimeInterval(-30), now: now))
        #expect(HistorySampling.isDue(enabled: true, lastAttempt: now.addingTimeInterval(-60), now: now))
        #expect(HistorySampling.isDue(enabled: true, lastAttempt: now.addingTimeInterval(-59.8), now: now))
    }

    @Test func offOrLowBatteryNeverSamples() {
        #expect(!HistorySampling.isDue(enabled: false, lastAttempt: nil, now: now))
        #expect(!HistorySampling.isDue(enabled: true, lastAttempt: nil, now: now, batteryPercent: 19))
        #expect(HistorySampling.isDue(enabled: true, lastAttempt: nil, now: now, batteryPercent: 20))
    }

    @Test func waitsUntilTheNextMinuteAtLeastOneSecond() {
        #expect(HistorySampling.wait(lastAttempt: nil, now: now) == 60)
        #expect(HistorySampling.wait(lastAttempt: now.addingTimeInterval(-15), now: now) == 45)
        #expect(HistorySampling.wait(lastAttempt: now.addingTimeInterval(-90), now: now) == 1)
        #expect(HistorySampling.wait(lastAttempt: now.addingTimeInterval(10), now: now) == 60)
    }

    @Test func aSkippedSampleIsRetriedWellBeforeTheNextMinute() {
        #expect(HistorySampling.skipRetry >= 1)
        #expect(HistorySampling.skipRetry * 4 <= HistorySampling.interval)
    }
}
