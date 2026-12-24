package com.rokpolar.otter.cli.terminal

/** 스냅샷의 색 표기를 화면 색(ARGB)으로 바꾼다. */
object Palette {
    const val BACKGROUND = 0xFF0D1615.toInt()
    const val FOREGROUND = 0xFFE3ECEA.toInt()
    const val CURSOR = 0xFF62C5CD.toInt()

    /** 어두운 배경에서 `ls`의 파란 디렉터리 이름까지 읽히는 16색. */
    private val BASE =
        intArrayOf(
            0xFF2B3837.toInt(),
            0xFFE5695B.toInt(),
            0xFF7FBF6A.toInt(),
            0xFFD9B44A.toInt(),
            0xFF6C9FE8.toInt(),
            0xFFC285D6.toInt(),
            0xFF55B9C2.toInt(),
            0xFFC9D3D1.toInt(),
            0xFF6B7F7C.toInt(),
            0xFFFF8F80.toInt(),
            0xFFA0DB8B.toInt(),
            0xFFF2D373.toInt(),
            0xFF93BDFA.toInt(),
            0xFFDDA6EE.toInt(),
            0xFF86DBE2.toInt(),
            0xFFFFFFFF.toInt(),
        )

    fun resolve(color: Int, default: Int): Int =
        when (color ushr 24) {
            1 -> indexed(color and 0xFF)
            2 -> OPAQUE or (color and 0xFFFFFF)
            else -> default
        }

    /** 0~15는 위의 표, 16~231은 6×6×6 색 상자, 232~255는 회색 24단계. */
    fun indexed(index: Int): Int {
        if (index < 16) return BASE[index]
        if (index >= 232) return (8 + 10 * (index - 232)).let { rgb(it, it, it) }
        val cube = index - 16
        return rgb(level(cube / 36), level(cube / 6 % 6), level(cube % 6))
    }

    /** 흐린 글자색. 배경 쪽으로 40% 섞는다. */
    fun dim(fg: Int, bg: Int): Int {
        fun mix(shift: Int): Int =
            ((fg ushr shift and 0xFF) * 3 + (bg ushr shift and 0xFF) * 2) / 5
        return rgb(mix(16), mix(8), mix(0))
    }

    private fun level(step: Int): Int = if (step == 0) 0 else 55 + 40 * step

    private fun rgb(r: Int, g: Int, b: Int): Int = OPAQUE or (r shl 16) or (g shl 8) or b

    private const val OPAQUE = 0xFF shl 24
}
