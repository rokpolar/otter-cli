package com.rokpolar.otter.cli.terminal

/**
 * 조합 중인 글자가 차지할 칸 수. 서버로 보낸 뒤의 폭은 Rust가 정하고, 여기서는 보내기 전의 한중일 글자만
 * 미리 맞춘다.
 */
object CharWidth {
    fun of(text: String): Int = text.codePoints().map(::of).sum()

    fun of(codePoint: Int): Int =
        when (codePoint) {
            in 0x1100..0x115F, // 한글 첫소리
            in 0x2E80..0x303E, // 한자 부수, 문장 부호
            in 0x3041..0x4DBF, // 가나, 한글 호환 낱자, 한자
            in 0x4E00..0x9FFF,
            in 0xAC00..0xD7A3, // 한글 음절
            in 0xF900..0xFAFF,
            in 0xFF00..0xFF60, // 전각
            in 0x20000..0x3FFFD -> 2
            in 0x1160..0x11FF -> 0 // 앞 글자에 붙는 가운뎃소리와 끝소리
            else -> 1
        }
}
