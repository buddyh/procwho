import Foundation
import Testing
@testable import ProcwhoKit

/// The client never runs two process snapshots at once. Uses a fake CLI, never this Mac's.
@Suite struct SampleClientTests {
    private func binary(_ body: String) throws -> URL {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent("procwho-sample-\(UUID())")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let executable = directory.appendingPathComponent("procwho")
        let script = """
        #!/bin/sh
        log="$(dirname "$0")/calls"
        printf 'start %s\\n' "$1" >> "$log"
        \(body)
        printf 'end %s\\n' "$1" >> "$log"
        """
        try Data(script.utf8).write(to: executable)
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: executable.path)
        return executable
    }

    private let slow = """
    case "$1" in
      sample) sleep 0.6; printf '%s\\n' 'sample stored' ;;
      status) sleep 0.6; printf '%s\\n' '{"workloads":[]}' ;;
    esac
    """

    private func calls(_ binary: URL) -> [String] {
        let text = (try? String(contentsOf: binary.deletingLastPathComponent().appendingPathComponent("calls"), encoding: .utf8)) ?? ""
        return text.split(separator: "\n").map(String.init)
    }

    /// Waits until the fake CLI has logged `line`, so the second call starts while the first runs.
    private func waitFor(_ line: String, in binary: URL) async throws {
        for _ in 0..<200 where !calls(binary).contains(line) { try await Task.sleep(for: .milliseconds(10)) }
        #expect(calls(binary).contains(line))
    }

    @Test func sampleRunsTheSampleCommand() async throws {
        let executable = try binary("printf '%s\\n' 'sample stored'")
        defer { try? FileManager.default.removeItem(at: executable.deletingLastPathComponent()) }
        #expect(try await ProcwhoClient(binary: executable.path).sample() == .stored)
        #expect(calls(executable) == ["start sample", "end sample"])
    }

    @Test func statusWaitsForARunningSample() async throws {
        let executable = try binary(slow)
        defer { try? FileManager.default.removeItem(at: executable.deletingLastPathComponent()) }
        let client = ProcwhoClient(binary: executable.path)
        let sample = Task { try await client.sample() }
        try await waitFor("start sample", in: executable)
        _ = try await client.status()
        #expect(try await sample.value == .stored)
        #expect(calls(executable) == ["start sample", "end sample", "start status", "end status"])
    }

    @Test func sampleIsSkippedWhileStatusOrAnotherSampleRuns() async throws {
        let executable = try binary(slow)
        defer { try? FileManager.default.removeItem(at: executable.deletingLastPathComponent()) }
        let client = ProcwhoClient(binary: executable.path)
        let status = Task { try await client.status() }
        try await waitFor("start status", in: executable)
        #expect(try await client.sample() == .skipped)
        _ = try await status.value
        let first = Task { try await client.sample() }
        try await waitFor("start sample", in: executable)
        #expect(try await client.sample() == .skipped)
        #expect(try await first.value == .stored)
        #expect(calls(executable) == ["start status", "end status", "start sample", "end sample"])
    }

    @Test func sampleIsSkippedDuringAWorktreeScan() async throws {
        let executable = try binary("""
        case "$1" in worktrees) sleep 0.6; printf '%s\\n' '{"worktrees":[]}' ;; esac
        """)
        defer { try? FileManager.default.removeItem(at: executable.deletingLastPathComponent()) }
        let client = ProcwhoClient(binary: executable.path)
        let scan = Task { try await client.runner.run(["worktrees"], key: "worktrees", timeout: 5) }
        try await waitFor("start worktrees", in: executable)
        #expect(try await client.sample() == .skipped)
        _ = try await scan.value
        #expect(!calls(executable).contains("start sample"))
    }

    @Test func aWorktreeScanStartedDuringASampleWaitsForIt() async throws {
        let executable = try binary("""
        case "$1" in
          sample) sleep 0.6; printf '%s\\n' 'sample stored' ;;
          worktrees) printf '%s\\n' '{"worktrees":[]}' ;;
        esac
        """)
        defer { try? FileManager.default.removeItem(at: executable.deletingLastPathComponent()) }
        let client = ProcwhoClient(binary: executable.path)
        let sample = Task { try await client.sample() }
        try await waitFor("start sample", in: executable)
        _ = try? await client.worktrees()
        #expect(try await sample.value == .stored)
        #expect(Array(calls(executable).prefix(3)) == ["start sample", "end sample", "start worktrees"])
    }
}
