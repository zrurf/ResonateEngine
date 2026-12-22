import UIKit

/// UIKit view-controller host that can be embedded in any iOS application.
/// Surface/lifecycle forwarding is kept separate from application scene code.
open class ResonateViewController: UIViewController {
    public let engine: ResonateEngine

    public init(engine: ResonateEngine) {
        self.engine = engine
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    public required init?(coder: NSCoder) {
        nil
    }

    open override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
    }

    open override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
    }
}
