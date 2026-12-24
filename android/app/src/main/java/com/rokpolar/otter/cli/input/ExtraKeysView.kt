package com.rokpolar.otter.cli.input

import android.annotation.SuppressLint
import android.content.Context
import android.util.AttributeSet
import android.view.Gravity
import android.view.HapticFeedbackConstants
import android.view.MotionEvent
import android.view.View
import android.view.ViewConfiguration
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.TextView
import com.rokpolar.otter.cli.Keys
import com.rokpolar.otter.cli.R

/** 가상 키보드에 없는 키를 늘 보여 주는 줄. 좁으면 옆으로 밀 수 있고, 키보드 버튼은 오른쪽에 고정된다. */
class ExtraKeysView(context: Context, attributes: AttributeSet?) :
    LinearLayout(context, attributes) {
    /** [Keys]의 번호나 문자를 받는다. */
    var onKey: (Int) -> Unit = {}
    var onCtrl: () -> Unit = {}
    var onAlt: () -> Unit = {}
    var onToggleKeyboard: () -> Unit = {}

    private val keys = LinearLayout(context)
    private val ctrl: TextView
    private val alt: TextView

    init {
        val scroll = HorizontalScrollView(context)
        scroll.isFillViewport = true
        scroll.isHorizontalScrollBarEnabled = false
        scroll.addView(keys, LayoutParams.WRAP_CONTENT, LayoutParams.MATCH_PARENT)
        addView(scroll, LayoutParams(0, LayoutParams.MATCH_PARENT, 1f))

        addKey("ESC", Keys.ESC)
        addKey("TAB", Keys.TAB)
        ctrl = addButton(keys, "CTRL") { onCtrl() }
        alt = addButton(keys, "ALT") { onAlt() }
        addKey("←", Keys.LEFT, repeats = true)
        addKey("↑", Keys.UP, repeats = true)
        addKey("↓", Keys.DOWN, repeats = true)
        addKey("→", Keys.RIGHT, repeats = true)
        addKey("HOME", Keys.HOME)
        addKey("END", Keys.END)
        addKey("PGUP", Keys.PAGE_UP, repeats = true)
        addKey("PGDN", Keys.PAGE_DOWN, repeats = true)
        for (char in "|/-~") addKey(char.toString(), char.code)
        addButton(this, "⌨") { onToggleKeyboard() }.contentDescription =
            context.getString(R.string.keyboard_toggle)
    }

    fun show(latch: ModifierLatch) {
        ctrl.show(latch.ctrl)
        alt.show(latch.alt)
    }

    private fun TextView.show(state: LatchState) {
        isSelected = state == LatchState.ONCE
        isActivated = state == LatchState.LOCKED
    }

    private fun addKey(label: String, key: Int, repeats: Boolean = false) {
        val button = addButton(keys, label) { onKey(key) }
        if (repeats) button.setOnTouchListener(Repeater { onKey(key) })
    }

    private fun addButton(parent: LinearLayout, label: String, onClick: () -> Unit): TextView {
        val density = resources.displayMetrics.density
        val button = TextView(context)
        button.text = label
        button.textSize = 14f
        button.gravity = Gravity.CENTER
        button.minWidth = (MIN_WIDTH_DP * density).toInt()
        button.setTextColor(context.getColorStateList(R.color.key_text))
        button.setBackgroundResource(R.drawable.bg_key)
        // 눌러도 터미널이 입력 초점을 잃지 않아야 키보드가 내려가지 않는다.
        button.isFocusable = false
        button.setOnClickListener {
            it.performHapticFeedback(HapticFeedbackConstants.KEYBOARD_TAP)
            onClick()
        }
        val margin = (GAP_DP * density).toInt()
        val params = LayoutParams(LayoutParams.WRAP_CONTENT, LayoutParams.MATCH_PARENT)
        if (parent === keys) params.weight = 1f
        params.setMargins(margin, margin, margin, margin)
        parent.addView(button, params)
        return button
    }

    /** 누르고 있으면 반복한다. 짧게 누르면 원래의 클릭으로 처리된다. */
    private class Repeater(private val action: () -> Unit) : OnTouchListener {
        private var repeat: Runnable? = null

        // 짧은 누름과 접근성 클릭은 뷰의 performClick이 그대로 처리한다.
        @SuppressLint("ClickableViewAccessibility")
        override fun onTouch(view: View, event: MotionEvent): Boolean {
            when (event.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    val task =
                        object : Runnable {
                            override fun run() {
                                // 반복이 시작되었으면 손을 뗄 때 한 번 더 보내지 않는다.
                                view.cancelPendingClick()
                                action()
                                view.postDelayed(this, REPEAT_MILLIS)
                            }
                        }
                    repeat = task
                    view.postDelayed(task, ViewConfiguration.getLongPressTimeout().toLong())
                }
                MotionEvent.ACTION_UP,
                MotionEvent.ACTION_CANCEL -> {
                    repeat?.let(view::removeCallbacks)
                    repeat = null
                }
            }
            return false
        }

        private fun View.cancelPendingClick() {
            isPressed = false
        }
    }

    private companion object {
        const val MIN_WIDTH_DP = 40
        const val GAP_DP = 2
        const val REPEAT_MILLIS = 50L
    }
}
