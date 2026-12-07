import Foundation

/// Typed calls to the procwho CLI. Prefers `status --json`; when the binary has no `status`
/// command it composes the same document from `top --json` and `findings --json` and reports
/// that it did so. The `status` probe is retried every 10 minutes, so a newer binary dropped
/// in place is picked up without restarting the app.
///
/// `status` and `sample` each take a full process snapshot, so they never run together: a
/// status refresh waits for a running sample, and a sample is skipped while any snapshot runs.
public actor ProcwhoClient {
    public enum StatusMode: String, Sendable { case native, fallback }
    public enum SampleResult: String, Sendable { case stored, skipped }

    public static let statusTimeout = 10.0
    public static let whyTimeout = 10.0
    public static let worktreesTimeout = 120.0
    public static let sampleTimeout = 30.0
    static let probeInterval = 600.0

    public let runner: CLIRunner
    private var fallbackSince: Date?
    private var membersUnsupportedSince: Date?
    private var snapshotRunning = false
    private var snapshotWaiters: [CheckedContinuation<Void, Never>] = []
    /// Worktree scans and why lookups started through this client and not yet finished.
    private var scansRunning = 0
    private var sampling = false
    private var sampleWaiters: [CheckedContinuation<Void, Never>] = []

    public init(binary: String) { runner = CLIRunner(binary: binary) }

    public var binary: String { runner.binary }

    public func status() async throws -> (StatusDoc, StatusMode) {
        await acquireSnapshot()
        defer { releaseSnapshot() }
        return try await statusSnapshot()
    }

    /// Records one history sample with `procwho sample`. Returns `.skipped`, without queueing,
    /// while a status refresh, a worktree scan, a why lookup or another sample is running. A scan
    /// or lookup that starts during a sample waits for it (samples are short), so the three
    /// never take a process snapshot at the same time.
    public func sample() async throws -> SampleResult {
        guard !snapshotRunning, scansRunning == 0 else { return .skipped }
        snapshotRunning = true
        sampling = true
        defer {
            sampling = false
            let waiters = sampleWaiters
            sampleWaiters = []
            waiters.forEach { $0.resume() }
            releaseSnapshot()
        }
        // Calls made on the runner directly, outside this client.
        for key in ["worktrees", "why"] where await runner.isRunning(key) { return .skipped }
        _ = try await runner.run(["sample"], key: "sample", timeout: Self.sampleTimeout)
        return .stored
    }

    /// Marks a scan or lookup as running (so no sample starts) and waits out a running sample.
    private func beginScan() async {
        scansRunning += 1
        while sampling {
            await withCheckedContinuation { sampleWaiters.append($0) }
        }
    }

    private func endScan() { scansRunning -= 1 }

    private func acquireSnapshot() async {
        while snapshotRunning {
            await withCheckedContinuation { snapshotWaiters.append($0) }
        }
        snapshotRunning = true
    }

    private func releaseSnapshot() {
        snapshotRunning = false
        if !snapshotWaiters.isEmpty { snapshotWaiters.removeFirst().resume() }
    }

    private func statusSnapshot() async throws -> (StatusDoc, StatusMode) {
        if let since = fallbackSince, Date().timeIntervalSince(since) < Self.probeInterval {
            return (try await composedStatus(), .fallback)
        }
        do {
            let base = ["status", "--json", "--limit", "0"]
            let retryMembers = membersUnsupportedSince.map { Date().timeIntervalSince($0) >= Self.probeInterval } ?? true
            let doc: StatusDoc
            do {
                doc = try await runner.decode(StatusDoc.self, base + (retryMembers ? ["--members"] : []), key: "status", timeout: Self.statusTimeout)
                if retryMembers { membersUnsupportedSince = nil }
            } catch CLIError.failed(_, let stderr) where retryMembers && Self.isUnsupportedMembers(stderr) {
                membersUnsupportedSince = Date()
                doc = try await runner.decode(StatusDoc.self, base, key: "status", timeout: Self.statusTimeout)
            }
            fallbackSince = nil
            return (doc, .native)
        } catch CLIError.failed(_, let stderr) where Self.isUnknownCommand(stderr) {
            fallbackSince = Date()
            return (try await composedStatus(), .fallback)
        }
    }

    private func composedStatus() async throws -> StatusDoc {
        // Sequential: both commands sample the process table; running them together would
        // double the momentary load for no gain.
        let top = try await runner.decode(TopDoc.self, ["top", "--json", "-n", "10000"], key: "status", timeout: Self.statusTimeout)
        let findings = try await runner.decode(FindingsDoc.self, ["findings", "--json"], key: "status", timeout: Self.statusTimeout)
        return StatusDoc.compose(top: top, findings: findings.findings)
    }

    public func why(_ target: String) async throws -> WhyDoc {
        await beginScan()
        defer { endScan() }
        return try await runner.decode(WhyDoc.self, ["why", target, "--json"], key: "why", timeout: Self.whyTimeout)
    }

    public func worktrees(settings: AppSettings = AppSettings()) async throws -> WorktreesDoc {
        await beginScan()
        defer { endScan() }
        return try await runner.decode(WorktreesDoc.self, settings.validated().worktreeArguments, key: "worktrees", timeout: Self.worktreesTimeout)
    }

    static func isUnsupportedMembers(_ stderr: String) -> Bool {
        let message = stderr.lowercased()
        return message.contains("--members") && ["unexpected", "unknown", "unrecognized", "unsupported"].contains { message.contains($0) }
    }

    static func isUnknownCommand(_ stderr: String) -> Bool {
        stderr.contains("unknown command 'status'") || stderr.contains("unknown command \"status\"")
    }
}
