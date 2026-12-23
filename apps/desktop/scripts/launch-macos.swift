// CI launches a private copy from the verified DMG. Never select an app
// by name or quit another process with the same bundle identifier.
import AppKit
import Darwin
import Foundation

enum LaunchFailure: Error {
    case runner, package, trace, exited, onboarding, identity, quit, timeout, shutdown
}

func launch(_ source: URL, in root: URL) throws {
    let manager = FileManager.default
    let copy = root.appendingPathComponent("TruongCode.app")
    try manager.copyItem(at: source, to: copy)
    let binary = copy.appendingPathComponent("Contents/MacOS/truongcode-desktop")
    guard manager.isExecutableFile(atPath: binary.path),
          binary.resolvingSymlinksInPath().path == binary.path else {
        throw LaunchFailure.package
    }
    let home = root.appendingPathComponent("Home")
    let workspace = home.appendingPathComponent("Empty workspace")
    let temporary = root.appendingPathComponent("Temp")
    for dir in [workspace, temporary] {
        try manager.createDirectory(at: dir, withIntermediateDirectories: true)
    }
    let trace = root.appendingPathComponent("desktop.stderr")
    guard manager.createFile(atPath: trace.path, contents: nil),
          let log = FileHandle(forWritingAtPath: trace.path) else { throw LaunchFailure.trace }
    defer { try? log.close() }

    let process = Process()
    process.executableURL = binary
    process.currentDirectoryURL = workspace
    process.environment = [
        "PATH": "/usr/bin:/bin:/usr/sbin:/sbin", "HOME": home.path,
        "CFFIXED_USER_HOME": home.path, "TMPDIR": temporary.path + "/",
        "XDG_CONFIG_HOME": home.appendingPathComponent("config").path,
        "XDG_STATE_HOME": home.appendingPathComponent("state").path,
        "XDG_DATA_HOME": home.appendingPathComponent("data").path,
        "TRUONGCODE_WORKSPACE": workspace.path, "TRUONGCODE_WINDOW_TRACE": "setup",
    ]
    process.standardError = log
    process.standardOutput = FileHandle.nullDevice
    process.standardInput = FileHandle.nullDevice
    try process.run()
    defer {
        if process.isRunning {
            _ = kill(process.processIdentifier, SIGKILL)
            process.waitUntilExit()
        }
    }

    // Neither stderr nor the user's display contents are copied to CI logs.
    func recorded(_ marker: String) throws -> Bool {
        let data = try Data(contentsOf: trace)
        return String(decoding: data, as: UTF8.self).split(whereSeparator: \.isNewline)
            .contains { $0 == "tc-window \(marker)" }
    }
    let deadline = ProcessInfo.processInfo.systemUptime + 80
    while try !recorded("onboarding-ready") {
        guard process.isRunning else { throw LaunchFailure.exited }
        guard ProcessInfo.processInfo.systemUptime < deadline else { throw LaunchFailure.onboarding }
        Thread.sleep(forTimeInterval: 0.25)
    }
    guard process.isRunning, try recorded("native-ready"),
          let installed = NSRunningApplication(processIdentifier: process.processIdentifier),
          installed.executableURL?.resolvingSymlinksInPath().path == binary.path,
          installed.bundleIdentifier == "com.iantruong.truongcode" else {
        throw LaunchFailure.identity
    }
    print("macOS installer opened the provider chooser")
    guard installed.terminate() else { throw LaunchFailure.quit }
    let closing = ProcessInfo.processInfo.systemUptime + 30
    while process.isRunning {
        guard ProcessInfo.processInfo.systemUptime < closing else { throw LaunchFailure.timeout }
        Thread.sleep(forTimeInterval: 0.1)
    }
    guard process.terminationReason == .exit, process.terminationStatus == 0,
          try recorded("shutdown-finished") else { throw LaunchFailure.shutdown }
    print("macOS workbench shut down cleanly")
}

func verify() throws {
    let env = ProcessInfo.processInfo.environment
    guard CommandLine.arguments.count == 2, env["GITHUB_ACTIONS"] == "true",
          env["RUNNER_OS"] == "macOS", let temp = env["RUNNER_TEMP"], temp.hasPrefix("/") else {
        throw LaunchFailure.runner
    }
    let parent = URL(fileURLWithPath: temp).resolvingSymlinksInPath()
    let source = URL(fileURLWithPath: CommandLine.arguments[1]).resolvingSymlinksInPath()
    guard source.lastPathComponent == "TruongCode.app",
          source.deletingLastPathComponent().lastPathComponent.hasPrefix("truongcode-volume."),
          source.deletingLastPathComponent().deletingLastPathComponent().path == parent.path else {
        throw LaunchFailure.package
    }
    let root = parent.appendingPathComponent("TruongCode launch \(UUID().uuidString)")
    try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
    defer { try? FileManager.default.removeItem(at: root) }
    try launch(source, in: root)
}

do {
    try verify()
} catch let failure as LaunchFailure {
    print("macOS installer launch failed at \(failure)")
    exit(1)
} catch {
    print("Could not run the macOS installer check")
    exit(1)
}
