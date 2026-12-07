import AppKit
import SwiftUI
import ProcwhoKit

struct WorktreeSettingsView: View {
    @Environment(AppModel.self) private var model
    var body: some View {
        @Bindable var store = model.settings
        Form {
            Section("Detection") {
                LabeledContent("Worktree detection", value: model.worktreesEnabled == true ? "On" : "Off")
                Text(model.worktreesEnabled == true
                     ? "Remove \(WorktreesOffView.setting) from \(model.configFileDisplayPath) to turn it off."
                     : "Set \(WorktreesOffView.setting) in \(model.configFileDisplayPath) to turn it on. Until then procwho runs no git.")
                    .font(Theme.caption).foregroundStyle(Theme.secondary)
                Button("Check again") { model.reloadConfiguration() }
            }
            Section("Search folders") {
                Text(model.worktreeFoldersText).font(Theme.caption).foregroundStyle(Theme.secondary)
                Button("Choose folders…") { model.chooseProjectFolders() }
            }
            Section("Scan") {
                Stepper("Stale after \(store.value.staleDays) days", value: $store.value.staleDays, in: 1...3650)
                Toggle("Check GitHub for merged pull requests", isOn: $store.value.checkPullRequests).help(Glossary.help("pr"))
                Picker("Rescan automatically", selection: $store.value.worktreeRescan) {
                    ForEach(WorktreeRescan.allCases, id: \.self) { Text($0.title).tag($0) }
                }
            }
            Section("History") {
                Toggle("Record process history", isOn: Binding(get: { model.recordsHistory },
                                                               set: { store.value.recordHistory = $0 }))
                Text("A worktree can only be marked ready after a day of process history. Unless you set this, it follows worktree detection.")
                    .font(Theme.caption).foregroundStyle(Theme.secondary)
            }
        }.formStyle(.grouped)
        .sheet(isPresented: Binding(get: { model.showingProjectFolders }, set: { model.showingProjectFolders = $0 })) { ProjectFoldersView() }
    }
}
