import LupineCore
import Observation
import SwiftUI

/// Changing the drive key: the user signs in once to sign the new key, then
/// the drive moves to it.
@MainActor
@Observable
final class KeyRotation {
    enum Step: Equatable {
        case intro
        case signIn
        case pairing(link: String)
        case signingIn
        case working
        case done(recoveryKey: String)
        case failed(String)
    }

    private(set) var step: Step
    private(set) var error: String?
    let app: AppModel
    private let resuming: Bool
    private var started = false
    private var pairing: SignerPairing?
    /// Stops the sign-in or the change under way.
    private var cancellation: Cancellation?
    private var gaveUp = false
    private var work: Task<Void, Never>?

    /// `resuming` finishes the rotation this Mac started, without signing in.
    init(app: AppModel, resuming: Bool) {
        self.app = app
        self.resuming = resuming
        step = resuming ? .working : .intro
    }

    var isWorking: Bool {
        step == .working
    }

    func start() {
        guard resuming, !started else { return }
        started = true
        work = Task {
            await change { try await app.continueRotation(cancellation: $0) }
        }
    }

    func showSignIn() {
        error = nil
        step = .signIn
    }

    /// An nsec or a `bunker://` link.
    func signIn(key: String) {
        error = nil
        step = .signingIn
        let cancellation = Cancellation()
        self.cancellation = cancellation
        work = Task {
            do {
                await rotate(
                    with: try await LupineCore.signIn(key: key, approval: SignerPage(), cancellation: cancellation)
                )
            } catch where !Task.isCancelled {
                self.error = error.localizedDescription
                step = .signIn
            } catch {}
        }
    }

    func pairSigner() {
        error = nil
        let pairing: SignerPairing
        do {
            pairing = try LupineCore.pairSigner(approval: SignerPage())
        } catch {
            self.error = error.localizedDescription
            return
        }
        self.pairing = pairing
        step = .pairing(link: pairing.link())
        work = Task {
            do {
                await rotate(with: try await pairing.accepted())
            } catch where !Task.isCancelled {
                self.error = error.localizedDescription
                step = .signIn
            } catch {}
        }
    }

    func back() {
        stopSignIn()
        error = nil
        step = .signIn
    }

    /// The sheet closed. A rotation under way goes on.
    func cancel() {
        if !isWorking {
            stopSignIn()
        }
    }

    /// Gives up the change, unless the new key is already announced: Lupine
    /// then finishes it when it opens the drive again.
    func cancelChange() {
        gaveUp = true
        cancellation?.cancel()
    }

    private func stopSignIn() {
        work?.cancel()
        work = nil
        cancellation?.cancel()
        cancellation = nil
        pairing?.cancel()
        pairing = nil
    }

    private func rotate(with session: SignIn) async {
        pairing = nil
        if !Task.isCancelled {
            await change { try await app.rotateKey(signIn: session, cancellation: $0) }
        }
        await session.close()
    }

    private func change(_ rotate: (Cancellation) async throws -> String) async {
        let cancellation = Cancellation()
        self.cancellation = cancellation
        step = .working
        do {
            step = .done(recoveryKey: try await rotate(cancellation))
        } catch {
            step = .failed(error.localizedDescription)
            if gaveUp, let info = app.info, info.nextDriveKey != nil, !info.rotationCommitted {
                await app.cancelRotation()
            }
        }
    }
}

struct KeyRotationView: View {
    @State private var rotation: KeyRotation
    @Environment(\.dismiss) private var dismiss
    @State private var key = ""

    init(app: AppModel, resuming: Bool) {
        _rotation = State(initialValue: KeyRotation(app: app, resuming: resuming))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            content
            if let error = rotation.error {
                Text(error)
                    .foregroundStyle(.red)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(20)
        .frame(width: 440)
        .interactiveDismissDisabled(rotation.isWorking)
        .task { rotation.start() }
        .onDisappear { rotation.cancel() }
    }

    @ViewBuilder
    private var content: some View {
        switch rotation.step {
        case .intro:
            Text("Change the Drive Key").font(.title3.bold())
            Text("A new key locks out a lost device and the current recovery key: neither can read what changes from then on. Your other devices will ask you to sign in again, and you get a new recovery key.")
                .fixedSize(horizontal: false, vertical: true)
            Text("Lupine needs your Nostr key once, to sign the new key. Syncing pauses until the change is done.")
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            HStack {
                Spacer()
                Button("Cancel") { dismiss() }
                Button("Continue") { rotation.showSignIn() }
                    .keyboardShortcut(.defaultAction)
            }
        case .signIn:
            Text("Sign In to Sign the New Key").font(.title3.bold())
            if let user = rotation.app.info?.user {
                Text("Sign in as \(Abbreviated.key(user)).")
                    .foregroundStyle(.secondary)
                    .help(user)
            }
            Button("Connect a Signer...") { rotation.pairSigner() }
            HStack {
                SecureField("bunker://... or nsec1...", text: $key)
                    .onSubmit(signIn)
                Button("Sign In", action: signIn)
                    .disabled(key.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
            HStack {
                Spacer()
                Button("Cancel") { dismiss() }
            }
        case .pairing(let link):
            PairingStep(link: link) { rotation.back() }
        case .signingIn:
            HStack(spacing: 12) {
                ProgressView().controlSize(.small)
                Text("Signing in...")
            }
            Text("A remote signer may ask you to approve Lupine.")
                .font(.callout)
                .foregroundStyle(.secondary)
            HStack {
                Spacer()
                Button("Back") { rotation.back() }
            }
        case .working:
            Text("Changing the Drive Key").font(.title3.bold())
            if let progress = rotation.app.rotation {
                if progress.total > 0 {
                    ProgressView(value: Double(progress.done), total: Double(progress.total)) {
                        Text(progress.label)
                    }
                } else {
                    HStack(spacing: 12) {
                        ProgressView().controlSize(.small)
                        Text("\(progress.label)...")
                    }
                }
            } else {
                HStack(spacing: 12) {
                    ProgressView().controlSize(.small)
                    Text("A remote signer may ask you to approve Lupine.")
                }
            }
            Text("Keep Lupine open until the change is done. If it quits, it finishes the change when it opens again.")
                .font(.callout)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            HStack {
                Spacer()
                Button("Cancel Change") {
                    rotation.cancelChange()
                    dismiss()
                }
            }
        case .done(let recoveryKey):
            Text("The drive has a new key. Your other devices will ask you to sign in again, and the previous recovery key no longer opens the drive.")
                .fixedSize(horizontal: false, vertical: true)
            RecoveryKeyStep(key: recoveryKey) { dismiss() }
        case .failed(let message):
            Text("The Key Change Did Not Finish").font(.title3.bold())
            Text(message)
                .foregroundStyle(.red)
                .fixedSize(horizontal: false, vertical: true)
            HStack {
                Spacer()
                Button("Close") { dismiss() }
                    .keyboardShortcut(.defaultAction)
            }
        }
    }

    private func signIn() {
        let key = key
        self.key = ""
        rotation.signIn(key: key)
    }
}
