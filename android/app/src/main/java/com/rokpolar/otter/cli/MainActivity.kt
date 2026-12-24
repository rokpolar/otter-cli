package com.rokpolar.otter.cli

import android.Manifest
import android.content.ClipboardManager
import android.content.Intent
import android.content.res.ColorStateList
import android.os.Build
import android.os.Bundle
import android.view.View
import android.view.inputmethod.EditorInfo
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity
import androidx.core.content.edit
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.isVisible
import androidx.core.view.updatePadding
import com.google.android.material.dialog.MaterialAlertDialogBuilder
import com.rokpolar.otter.cli.databinding.ActivityMainBinding
import com.rokpolar.otter.cli.databinding.DialogTcpBinding
import com.rokpolar.otter.cli.input.ModifierLatch
import com.rokpolar.otter.cli.input.PasteText
import com.rokpolar.otter.cli.terminal.GridSize
import com.rokpolar.otter.cli.terminal.TerminalView

class MainActivity : AppCompatActivity(), ConsoleController.Listener, TerminalView.Host {
    private lateinit var views: ActivityMainBinding
    private lateinit var controller: ConsoleController
    private lateinit var accessories: AccessoryLink
    private lateinit var keeper: SessionKeeper
    private val preferences by lazy { getSharedPreferences("console", MODE_PRIVATE) }
    private val latch: ModifierLatch = ModifierLatch { showLatch() }
    private var dialog: AlertDialog? = null

    /** 거절해도 연결은 유지된다. 열려 있는 셸이 알림에 보이지 않을 뿐이다. */
    private val notificationPermission =
        registerForActivityResult(ActivityResultContracts.RequestPermission()) {
            keeper.refreshService()
        }

    private val confirmBack =
        object : OnBackPressedCallback(false) {
            override fun handleOnBackPressed() = confirmDisconnect()
        }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val app = application as OtterCliApp
        controller = app.controller
        accessories = app.accessories
        keeper = app.keeper
        views = ActivityMainBinding.inflate(layoutInflater)
        setContentView(views.root)
        keepClearOfSystemBarsAndKeyboard()

        views.terminal.host = this
        views.terminal.latch = latch
        views.terminal.setFontSize(
            preferences.getInt(FONT_SIZE, TerminalView.DEFAULT_FONT_SP)
        )
        views.extraKeys.onKey = views.terminal::pressExtraKey
        views.extraKeys.onCtrl = {
            views.terminal.finishComposing()
            latch.tapCtrl()
        }
        views.extraKeys.onAlt = {
            views.terminal.finishComposing()
            latch.tapAlt()
        }
        views.extraKeys.onToggleKeyboard = ::toggleKeyboard
        views.fontSmaller.setOnClickListener {
            views.terminal.setFontSize(views.terminal.fontSize - 1)
        }
        views.fontLarger.setOnClickListener {
            views.terminal.setFontSize(views.terminal.fontSize + 1)
        }
        views.paste.setOnClickListener { pasteClipboard() }
        views.keyboard.setOnClickListener { toggleKeyboard() }
        views.disconnect.setOnClickListener { confirmDisconnect() }
        views.licenses.setOnClickListener { showLicenses() }
        onBackPressedDispatcher.addCallback(this, confirmBack)

        controller.listener = this
        // 다시 만들어진 액티비티에는 이미 처리한 인텐트가 그대로 들어 있다.
        if (savedInstanceState == null) accessories.onIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        accessories.onIntent(intent)
    }

    override fun onStart() {
        super.onStart()
        keeper.onActivityShown()
    }

    override fun onStop() {
        keeper.onActivityHidden()
        super.onStop()
    }

    override fun onResume() {
        super.onResume()
        // 시스템의 "앱을 열까요?" 창은 이 화면을 가리기만 한다. 그 창을 취소한 뒤에도 연결할 수 있도록
        // onStart가 아니라 여기서 확인한다. 꽂을 때마다 한 번만 처리하므로 되풀이해 묻지 않는다.
        accessories.checkAttached()
    }

    override fun onDestroy() {
        dialog?.dismiss()
        // 앱을 닫자마자 다시 열면 새 액티비티가 먼저 등록되어 있을 수 있다.
        if (controller.listener === this) {
            controller.listener = null
            // 화면 구성이 바뀌어 다시 만들어지는 중이면 연결을 유지한다.
            if (isFinishing) controller.disconnect()
        }
        super.onDestroy()
    }

    /** 시스템 막대와 가상 키보드만큼 안쪽으로 줄인다. 터미널의 높이가 바뀌면 칸 수도 다시 계산된다. */
    private fun keepClearOfSystemBarsAndKeyboard() {
        WindowCompat.setDecorFitsSystemWindows(window, false)
        ViewCompat.setOnApplyWindowInsetsListener(views.root) { root, insets ->
            val covered =
                insets.getInsets(
                    WindowInsetsCompat.Type.systemBars() or
                        WindowInsetsCompat.Type.displayCutout() or
                        WindowInsetsCompat.Type.ime()
                )
            root.updatePadding(covered.left, covered.top, covered.right, covered.bottom)
            WindowInsetsCompat.CONSUMED
        }
    }

    // --- 연결 상태 ---

    override fun onStateChanged(state: ConsoleState) {
        val ready = state as? ConsoleState.Ready
        val isReady = ready != null
        views.console.visibility = if (isReady) View.VISIBLE else View.INVISIBLE
        views.consoleButtons.isVisible = isReady
        views.waiting.isVisible = !isReady
        views.badgeShell.isVisible = ready?.isUnauthenticatedShell == true
        views.badgeCustomLogin.isVisible = ready?.isCustomLogin == true
        // 화면이 꺼지면 시스템이 앱을 멈춰 연결이 끊어진다.
        views.root.keepScreenOn = isReady
        confirmBack.isEnabled = isReady
        dialog?.dismiss()

        when (state) {
            is ConsoleState.Ready -> {
                showStatus(state.hostname, R.color.river)
                latch.reset()
                views.terminal.requestFocus()
                setKeyboardVisible(true)
                askForNotificationsOnce()
            }
            ConsoleState.Connecting -> {
                showStatus(getString(R.string.status_connecting), R.color.kelp)
                views.notice.isVisible = false
                views.waitingTitle.setText(R.string.status_connecting)
                views.waitingHint.setText(R.string.connecting_hint)
                views.waitingAction.setText(R.string.cancel)
                views.waitingAction.setOnClickListener { controller.disconnect() }
            }
            is ConsoleState.Waiting -> {
                showStatus(getString(R.string.status_waiting), R.color.ink_muted)
                views.terminal.screen = null
                views.notice.isVisible = state.ended != null
                views.notice.text = state.ended?.let(::describe)
                views.waitingTitle.setText(R.string.waiting_title)
                views.waitingHint.setText(R.string.waiting_hint)
                views.waitingAction.setText(R.string.tcp_open)
                views.waitingAction.setOnClickListener { askTcpAddress() }
                setKeyboardVisible(false)
            }
        }
    }

    override fun onScreenChanged(screen: Screen) {
        views.terminal.screen = screen
    }

    private fun askForNotificationsOnce() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        if (preferences.getBoolean(ASKED_NOTIFICATIONS, false)) return
        preferences.edit { putBoolean(ASKED_NOTIFICATIONS, true) }
        notificationPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
    }

    private fun showStatus(text: String, dotColor: Int) {
        views.statusText.text = text
        views.statusDot.backgroundTintList = ColorStateList.valueOf(getColor(dotColor))
    }

    private fun describe(ended: Ended): String {
        val message =
            when (val reason = ended.reason) {
                is Ended.Reason.Closed -> describe(reason)
                is Ended.Reason.OpenFailed -> getString(R.string.ended_open_failed, reason.message)
                Ended.Reason.LeftInBackground -> getString(R.string.ended_in_background)
                Ended.Reason.PermissionDenied -> getString(R.string.ended_permission_denied)
            }
        return if (ended.isAccessory) "$message\n${getString(R.string.replug)}" else message
    }

    private fun describe(reason: Ended.Reason.Closed): String =
        when (reason.cause) {
            CloseCause.NONE,
            CloseCause.LOCAL -> getString(R.string.ended_local)
            CloseCause.SERVER ->
                when (reason.closeReason) {
                    1 -> getString(R.string.ended_shell_exited)
                    3 -> getString(R.string.ended_unsupported_version)
                    5 -> getString(R.string.ended_server_shutdown)
                    6 -> getString(R.string.ended_server_error)
                    else -> getString(R.string.ended_server_other, reason.closeReason)
                }
            CloseCause.DISCONNECTED -> getString(R.string.ended_disconnected, reason.detail)
            CloseCause.PROTOCOL_ERROR -> getString(R.string.ended_protocol_error, reason.detail)
            CloseCause.READY_TIMEOUT -> getString(R.string.ended_ready_timeout)
            CloseCause.TIMEOUT -> getString(R.string.ended_timeout)
        }

    private fun confirmDisconnect() {
        show(
            MaterialAlertDialogBuilder(this)
                .setTitle(R.string.disconnect_title)
                .setMessage(R.string.disconnect_message)
                .setNegativeButton(R.string.cancel, null)
                .setPositiveButton(R.string.disconnect) { _, _ -> controller.disconnect() }
                .create()
        )
    }

    /** packaging/licenses/generate.py가 만든 파일을 보여 준다. */
    private fun showLicenses() {
        val text = resources.openRawResource(R.raw.licenses).bufferedReader().use { it.readText() }
        show(
            MaterialAlertDialogBuilder(this)
                .setTitle(R.string.licenses)
                .setMessage(text)
                .setPositiveButton(R.string.close, null)
                .create()
        )
    }

    private fun askTcpAddress() {
        val form = DialogTcpBinding.inflate(layoutInflater)
        form.address.setText(preferences.getString(TCP_ADDRESS, TcpAddress.DEFAULT))
        val prompt =
            MaterialAlertDialogBuilder(this)
                .setTitle(R.string.tcp_title)
                .setMessage(R.string.tcp_message)
                .setView(form.root)
                .setNegativeButton(R.string.cancel, null)
                .setPositiveButton(R.string.tcp_connect, null)
                .create()
        fun submit() {
            val text = form.address.text?.toString().orEmpty()
            val address = TcpAddress.parse(text)
            if (address == null) {
                form.addressLayout.error = getString(R.string.tcp_invalid)
                return
            }
            preferences.edit { putString(TCP_ADDRESS, text) }
            controller.connect(
                Target(isAccessory = false) { size ->
                    NativeBridge.connectTcp(address.host, address.port, size.cols, size.rows)
                }
            )
        }
        form.address.setOnEditorActionListener { _, action, _ ->
            (action == EditorInfo.IME_ACTION_GO).also { if (it) submit() }
        }
        show(prompt)
        // 주소가 틀렸을 때 닫히지 않도록, 보인 뒤에 누름 처리를 바꾼다.
        prompt.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener { submit() }
    }

    private fun show(next: AlertDialog) {
        dialog?.dismiss()
        dialog = next
        next.show()
    }

    // --- 터미널 입력 ---

    private fun showLatch() = views.extraKeys.show(latch)

    override fun sendText(text: String) = report(controller.sendText(text))

    override fun sendKey(key: Int, modifiers: Int) = report(controller.sendKey(key, modifiers))

    override fun scrollTo(lines: Int): Int = controller.scrollTo(lines)

    override fun onGridChanged(size: GridSize) = controller.resize(size)

    override fun onFontSizeChanged(sp: Int) = preferences.edit { putInt(FONT_SIZE, sp) }

    override fun onTapped() = setKeyboardVisible(true)

    override fun pasteClipboard() {
        val clip = getSystemService(ClipboardManager::class.java).primaryClip
        val text = clip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(this)
        if (text.isNullOrEmpty()) toast(R.string.paste_empty) else paste(text.toString())
    }

    override fun paste(text: String) {
        val content = PasteText(text)
        if (!content.needsConfirmation) return report(controller.paste(text))
        show(
            MaterialAlertDialogBuilder(this)
                .setTitle(getString(R.string.paste_title, content.lineCount))
                .setMessage("${getString(R.string.paste_message)}\n\n${content.preview()}")
                .setNegativeButton(R.string.cancel, null)
                .setPositiveButton(R.string.paste) { _, _ -> report(controller.paste(text)) }
                .create()
        )
    }

    private fun report(status: SendStatus) {
        when (status) {
            SendStatus.TOO_LARGE -> toast(R.string.send_too_large)
            SendStatus.FULL -> toast(R.string.send_full)
            // 연결이 끝난 것은 화면 전체가 알려 준다.
            SendStatus.SENT,
            SendStatus.NOT_READY,
            SendStatus.CLOSED -> {}
        }
    }

    private fun toast(message: Int) = Toast.makeText(this, message, Toast.LENGTH_SHORT).show()

    private fun toggleKeyboard() {
        val insets = ViewCompat.getRootWindowInsets(views.root)
        setKeyboardVisible(insets?.isVisible(WindowInsetsCompat.Type.ime()) != true)
    }

    private fun setKeyboardVisible(isVisible: Boolean) {
        val insets = WindowCompat.getInsetsController(window, views.terminal)
        if (isVisible) {
            views.terminal.requestFocus()
            insets.show(WindowInsetsCompat.Type.ime())
        } else {
            insets.hide(WindowInsetsCompat.Type.ime())
        }
    }

    private companion object {
        const val FONT_SIZE = "font_size"
        const val ASKED_NOTIFICATIONS = "asked_notifications"
        const val TCP_ADDRESS = "tcp_address"
    }
}
