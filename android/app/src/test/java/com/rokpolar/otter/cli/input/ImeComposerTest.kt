package com.rokpolar.otter.cli.input

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class ImeComposerTest {
    private val log = mutableListOf<String>()
    private var chords = 0

    private val composer =
        ImeComposer(
            object : ImeComposer.Output {
                override val hasModifiers: Boolean
                    get() = chords > 0

                override fun text(text: String) {
                    log += text
                }

                override fun chord(codePoint: Int) {
                    chords--
                    log += "^" + String(Character.toChars(codePoint))
                }

                override fun backspace(count: Int) {
                    log += "<BS*$count>"
                }

                override fun delete(count: Int) {
                    log += "<DEL*$count>"
                }

                override fun enter() {
                    log += "<CR>"
                }

                override fun paste(text: String) {
                    log += "<paste:$text>"
                }

                override fun pendingChanged() {}

                override fun resetKeyboard() {
                    log += "<reset>"
                }
            }
        )

    private fun expect(vararg entries: String, pending: String = "") {
        assertEquals(entries.toList(), log)
        assertEquals(pending, composer.pending)
        log.clear()
    }

    @Test
    fun hangulIsShownWhileComposingAndSentWhenCommitted() {
        for (step in listOf("ㅎ", "하", "한")) {
            composer.setComposing(step)
            expect(pending = step)
        }
        composer.commit("한")
        expect("한")
        composer.setComposing("ㄱ")
        composer.finish()
        expect("ㄱ")
    }

    @Test
    fun clearingEverythingIsBounded() {
        composer.deleteSurrounding(Int.MAX_VALUE, Int.MAX_VALUE)
        expect("<BS*256>", "<DEL*256>")
        composer.deleteSurrounding(-1, 0)
        expect()
    }

    /** "한" 뒤에 모음이 오면 받침이 다음 글자로 넘어간다. */
    @Test
    fun hangulSyllableSplitsWhileTyping() {
        composer.setComposing("한")
        composer.commit("하")
        composer.setComposing("나")
        expect("하", pending = "나")
    }

    @Test
    fun backspaceInsideACompositionStaysOnScreen() {
        composer.setComposing("한")
        composer.setComposing("하")
        composer.setComposing("ㅎ")
        composer.setComposing("")
        expect()
        composer.finish()
        expect()
    }

    @Test
    fun composingEnglishIsSentImmediately() {
        composer.setComposing("l")
        composer.setComposing("ls")
        expect("l", "s")
        composer.setComposing("l")
        expect("<BS*1>")
        composer.commit("l ")
        expect(" ")
        composer.finish()
        expect()
    }

    @Test
    fun autocorrectionRewritesOnlyTheDifference() {
        composer.setComposing("teh")
        composer.commit("the ")
        expect("teh", "<BS*2>", "he ")
    }

    @Test
    fun mixedCompositionSendsTheAsciiPart() {
        composer.setComposing("ab한")
        expect("ab", pending = "한")
        composer.commit("ab한글")
        expect("한글")
    }

    @Test
    fun enterNeverErasesTheComposition() {
        composer.setComposing("ls")
        composer.commit("\n")
        expect("ls", "<CR>")
        composer.setComposing("한")
        composer.commit("\n")
        expect("한", "<CR>")
        composer.setComposing("pwd")
        composer.commit("pwd\n")
        expect("pwd", "<CR>")
    }

    @Test
    fun multiLineCommitIsAPaste() {
        composer.commit("a\nb")
        composer.commit("reboot\n")
        expect("<paste:a\nb>", "<paste:reboot\n>")
    }

    @Test
    fun modifiersTurnTextIntoShortcuts() {
        chords = 1
        composer.setComposing("ㅊ")
        expect("^ㅊ", "<reset>")
        chords = 1
        composer.commit("c")
        expect("^c", "<reset>")
        // 원샷은 첫 글자에만 적용된다.
        chords = 1
        composer.commit("cd")
        expect("^c", "d", "<reset>")
    }

    @Test
    fun otherKeysFlushTheCompositionFirst() {
        composer.setComposing("한")
        composer.flush()
        expect("한", "<reset>")
        composer.setComposing("ls")
        composer.flush()
        expect("ls", "<reset>")
        composer.flush()
        expect()
    }

    @Test
    fun deletingAroundTheCursor() {
        composer.deleteSurrounding(2, 1)
        expect("<BS*2>", "<DEL*1>")
        composer.deleteSurrounding(0, 0)
        expect()
    }

    /** Gboard는 스페이스를 두 번 치면 앞의 공백을 ". "로 바꾸려 한다. */
    @Test
    fun doubleSpaceStaysTwoSpaces() {
        composer.commit("a")
        composer.commit(" ")
        assertTrue(composer.replace(1, ". "))
        composer.commit(" ")
        expect("a", " ", " ", " ")
    }

    @Test
    fun onlyTheTextJustCommittedCanBeReplaced() {
        composer.commit("teh")
        assertTrue(composer.replace(3, "the"))
        expect("teh", "<BS*3>", "the")

        composer.commit("teh")
        assertFalse(composer.replace(2, "he"))
        composer.flush()
        assertFalse(composer.replace(3, "the"))
        composer.commit(" ")
        composer.deleteSurrounding(1, 0)
        assertFalse(composer.replace(1, ". "))
        composer.commit(" ")
        composer.setComposing("한")
        assertFalse(composer.replace(1, ". "))
        expect("teh", " ", "<BS*1>", " ", pending = "한")
    }
}
