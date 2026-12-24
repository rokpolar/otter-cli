package com.rokpolar.otter.cli.terminal

import android.annotation.SuppressLint
import android.content.Context
import android.graphics.Canvas
import android.text.InputType
import android.util.AttributeSet
import android.util.TypedValue
import android.view.GestureDetector
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.ScaleGestureDetector
import android.view.View
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import android.widget.OverScroller
import com.rokpolar.otter.cli.Keys
import com.rokpolar.otter.cli.Mods
import com.rokpolar.otter.cli.Screen
import com.rokpolar.otter.cli.input.ImeComposer
import com.rokpolar.otter.cli.input.KeyMap
import com.rokpolar.otter.cli.input.ModifierLatch
import com.rokpolar.otter.cli.input.TerminalInputConnection
import kotlin.math.roundToInt

/** 터미널 화면을 그리고 키보드와 터치를 입력으로 바꾼다. */
class TerminalView(context: Context, attributes: AttributeSet?) : View(context, attributes) {
    /** 뷰가 만든 입력을 받는 쪽. */
    interface Host {
        fun sendText(text: String)

        fun sendKey(key: Int, modifiers: Int)

        /** 여러 줄이면 사용자에게 확인하고 붙여넣는다. */
        fun paste(text: String)

        fun pasteClipboard()

        /** 실제로 올라간 줄 수를 돌려준다. */
        fun scrollTo(lines: Int): Int

        fun onGridChanged(size: GridSize)

        fun onFontSizeChanged(sp: Int)

        fun onTapped()
    }

    var host: Host? = null

    /** 보조 키바와 함께 쓰는 `CTRL`, `ALT` 상태. */
    var latch = ModifierLatch()

    var screen: Screen? = null
        set(value) {
            field = value
            invalidate()
        }

    var fontSize = DEFAULT_FONT_SP
        private set

    private val renderer = TerminalRenderer()
    private val keyboard: InputMethodManager =
        context.getSystemService(InputMethodManager::class.java)
    private var grid: GridSize? = null

    private val composer =
        ImeComposer(
            object : ImeComposer.Output {
                override val hasModifiers: Boolean
                    get() = latch.isActive

                override fun text(text: String) {
                    scrollToBottom()
                    host?.sendText(text)
                }

                override fun chord(codePoint: Int) = send(codePoint, latch.consume())

                override fun backspace(count: Int) =
                    repeat(count) { send(Keys.BACKSPACE, latch.consume()) }

                override fun delete(count: Int) =
                    repeat(count) { send(Keys.DELETE, latch.consume()) }

                override fun enter() = send(Keys.ENTER, latch.consume())

                override fun paste(text: String) {
                    scrollToBottom()
                    host?.paste(text)
                }

                override fun pendingChanged() = invalidate()

                override fun resetKeyboard() = keyboard.restartInput(this@TerminalView)
            }
        )

    init {
        isFocusable = true
        isFocusableInTouchMode = true
        // 초점이 있을 때 시스템이 터미널 전체를 밝게 덮지 않게 한다.
        defaultFocusHighlightEnabled = false
        applyFontSize()
    }

    // --- 글자 크기와 칸 수 ---

    fun setFontSize(sp: Int) {
        val size = sp.coerceIn(MIN_FONT_SP, MAX_FONT_SP)
        if (size == fontSize) return
        fontSize = size
        applyFontSize()
        updateGrid()
        invalidate()
        host?.onFontSizeChanged(size)
    }

    private fun applyFontSize() {
        renderer.setTextSize(
            TypedValue.applyDimension(
                TypedValue.COMPLEX_UNIT_SP,
                fontSize.toFloat(),
                resources.displayMetrics,
            )
        )
    }

    /** 키보드가 열리거나 화면이 돌면 뷰의 높이가 바뀌어 여기로 온다. */
    override fun onSizeChanged(width: Int, height: Int, oldWidth: Int, oldHeight: Int) {
        updateGrid()
    }

    private fun updateGrid() {
        val size =
            GridSize.fitting(width, height, renderer.cellWidth, renderer.cellHeight) ?: return
        if (size == grid) return
        grid = size
        host?.onGridChanged(size)
    }

    override fun onDraw(canvas: Canvas) {
        canvas.drawColor(Palette.BACKGROUND)
        screen?.let { renderer.draw(canvas, it, composer.pending, isFocused) }
    }

    override fun onFocusChanged(
        gainFocus: Boolean,
        direction: Int,
        previouslyFocusedRect: android.graphics.Rect?,
    ) {
        super.onFocusChanged(gainFocus, direction, previouslyFocusedRect)
        invalidate()
    }

    // --- 키 입력 ---

    /** 보조 키바의 키. */
    fun pressExtraKey(key: Int) {
        composer.flush()
        send(key, latch.consume())
    }

    /** 수정자를 켜기 전에 조합 중인 글자를 확정한다. 이어지는 글자와 합쳐지면 단축키가 되지 않는다. */
    fun finishComposing() = composer.flush()

    private fun send(key: Int, modifiers: Int) {
        scrollToBottom()
        host?.sendKey(key, modifiers)
    }

    override fun onCheckIsTextEditor(): Boolean = true

    override fun onCreateInputConnection(attributes: EditorInfo): InputConnection {
        // TYPE_NULL이나 비밀번호 유형은 키보드에 따라 한글 조합이 꺼지므로 일반 텍스트로 알린다.
        attributes.inputType =
            InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        attributes.imeOptions =
            EditorInfo.IME_ACTION_NONE or
                EditorInfo.IME_FLAG_NO_FULLSCREEN or
                EditorInfo.IME_FLAG_NO_EXTRACT_UI or
                EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING
        attributes.initialSelStart = 0
        attributes.initialSelEnd = 0
        return TerminalInputConnection(this, composer) { host?.pasteClipboard() }
    }

    /**
     * 물리 키보드의 Ctrl·Alt 조합은 IME보다 먼저 받는다. 한글 자판의 IME는 `Ctrl+C`를 삼키기도 한다.
     */
    override fun onKeyPreIme(keyCode: Int, event: KeyEvent): Boolean {
        // 뒤로 가기로 바뀐 ESC는 IME가 키보드를 닫는 데 쓰기 전에 가로챈다.
        if (KeyMap.isRemappedEscape(keyCode, event.scanCode)) {
            if (event.action == KeyEvent.ACTION_DOWN) onKeyDown(KeyEvent.KEYCODE_ESCAPE, event)
            return true
        }
        val isChord = event.isCtrlPressed || event.isAltPressed
        if (!isChord || event.action != KeyEvent.ACTION_DOWN) return false
        return onKeyDown(keyCode, event)
    }

    override fun onKeyDown(keyCode: Int, event: KeyEvent): Boolean {
        if (isPasteShortcut(keyCode, event)) {
            composer.flush()
            host?.pasteClipboard()
            return true
        }
        val stroke =
            KeyMap.stroke(keyCode, event.metaState, event::getUnicodeChar)
                ?: return super.onKeyDown(keyCode, event)
        composer.flush()
        send(stroke.key, stroke.modifiers or latch.consume())
        return true
    }

    override fun onKeyUp(keyCode: Int, event: KeyEvent): Boolean =
        KeyMap.stroke(keyCode, event.metaState, event::getUnicodeChar) != null ||
            super.onKeyUp(keyCode, event)

    /** `Ctrl+V`는 셸과 편집기가 쓰므로 터미널의 관례대로 Shift를 더한다. */
    private fun isPasteShortcut(keyCode: Int, event: KeyEvent): Boolean =
        keyCode == KeyEvent.KEYCODE_V &&
            event.hasModifiers(KeyEvent.META_CTRL_ON or KeyEvent.META_SHIFT_ON)

    // --- 터치 ---

    private val scroller = OverScroller(context)

    /** 손가락을 따라가는 스크롤 위치(픽셀). 줄 단위로만 화면에 반영된다. */
    private var scrollPixels = 0f

    private val gestures =
        GestureDetector(
            context,
            object : GestureDetector.SimpleOnGestureListener() {
                override fun onDown(event: MotionEvent): Boolean {
                    scroller.forceFinished(true)
                    scrollPixels = (screen?.scrollback ?: 0) * renderer.cellHeight
                    return true
                }

                override fun onScroll(
                    start: MotionEvent?,
                    event: MotionEvent,
                    distanceX: Float,
                    distanceY: Float,
                ): Boolean {
                    if (!scaling.isInProgress) scrollBy(-distanceY)
                    return true
                }

                override fun onFling(
                    start: MotionEvent?,
                    event: MotionEvent,
                    velocityX: Float,
                    velocityY: Float,
                ): Boolean {
                    scroller.fling(
                        0,
                        scrollPixels.toInt(),
                        0,
                        velocityY.toInt(),
                        0,
                        0,
                        0,
                        Int.MAX_VALUE,
                    )
                    postInvalidateOnAnimation()
                    return true
                }

                override fun onSingleTapUp(event: MotionEvent): Boolean {
                    performClick()
                    return true
                }
            },
        )

    private val scaling =
        ScaleGestureDetector(
            context,
            object : ScaleGestureDetector.SimpleOnScaleGestureListener() {
                private var size = 0f

                override fun onScaleBegin(detector: ScaleGestureDetector): Boolean {
                    size = fontSize.toFloat()
                    return true
                }

                override fun onScale(detector: ScaleGestureDetector): Boolean {
                    size *= detector.scaleFactor
                    setFontSize(size.roundToInt())
                    return true
                }
            },
        )

    private fun scrollBy(pixels: Float) {
        val cellHeight = renderer.cellHeight
        val target = (scrollPixels + pixels).coerceAtLeast(0f)
        val lines = (target / cellHeight).toInt()
        val actual = host?.scrollTo(lines) ?: 0
        // 맨 위를 넘겨 끈 만큼은 버린다. 남겨 두면 되돌아올 때 그만큼 움직이지 않는다.
        scrollPixels = if (actual < lines) actual * cellHeight else target
        if (actual < lines) scroller.forceFinished(true)
    }

    override fun computeScroll() {
        if (!scroller.computeScrollOffset()) return
        scrollBy(scroller.currY - scrollPixels)
        postInvalidateOnAnimation()
    }

    private fun scrollToBottom() {
        scroller.forceFinished(true)
        if ((screen?.scrollback ?: 0) > 0) host?.scrollTo(0)
    }

    @SuppressLint("ClickableViewAccessibility") // onSingleTapUp이 performClick을 부른다.
    override fun onTouchEvent(event: MotionEvent): Boolean {
        scaling.onTouchEvent(event)
        gestures.onTouchEvent(event)
        return true
    }

    override fun performClick(): Boolean {
        super.performClick()
        requestFocus()
        host?.onTapped()
        return true
    }

    companion object {
        const val DEFAULT_FONT_SP = 15
        const val MIN_FONT_SP = 7
        const val MAX_FONT_SP = 40
    }
}
