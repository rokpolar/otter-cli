package com.rokpolar.otter.cli.input

import com.rokpolar.otter.cli.Mods

/** 보조 키바의 `CTRL`, `ALT` 버튼 상태. */
enum class LatchState {
    OFF,

    /** 다음 키 하나에만 적용된다. */
    ONCE,
    LOCKED,
}

/** 누를 때마다 꺼짐 → 원샷 → 잠금 → 꺼짐으로 바뀐다. */
class ModifierLatch(private val onChange: () -> Unit = {}) {
    var ctrl = LatchState.OFF
        private set

    var alt = LatchState.OFF
        private set

    val isActive: Boolean
        get() = ctrl != LatchState.OFF || alt != LatchState.OFF

    fun tapCtrl() {
        ctrl = ctrl.next()
        onChange()
    }

    fun tapAlt() {
        alt = alt.next()
        onChange()
    }

    /** 키 하나에 적용할 [Mods]. 원샷은 이때 풀린다. */
    fun consume(): Int {
        if (!isActive) return Mods.NONE
        val modifiers =
            (if (ctrl != LatchState.OFF) Mods.CTRL else 0) or
                (if (alt != LatchState.OFF) Mods.ALT else 0)
        if (ctrl == LatchState.ONCE) ctrl = LatchState.OFF
        if (alt == LatchState.ONCE) alt = LatchState.OFF
        onChange()
        return modifiers
    }

    fun reset() {
        ctrl = LatchState.OFF
        alt = LatchState.OFF
        onChange()
    }

    private fun LatchState.next(): LatchState =
        LatchState.entries[(ordinal + 1) % LatchState.entries.size]
}
