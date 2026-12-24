package com.rokpolar.otter.cli.terminal

import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.Path
import android.graphics.RectF
import android.graphics.Typeface
import com.rokpolar.otter.cli.Attr
import com.rokpolar.otter.cli.Screen
import kotlin.math.abs
import kotlin.math.ceil
import kotlin.math.roundToInt

/**
 * 화면을 캔버스에 그린다.
 *
 * 글자는 언제나 자기 칸의 왼쪽 경계에서 시작한다. 폭이 일정한 ASCII만 한 번에 이어 그리고, 대체 글꼴로 나올 수
 * 있는 나머지는 하나씩 칸에 맞춰 그려 뒤따르는 글자가 밀리지 않게 한다.
 */
class TerminalRenderer {
    private val regular = Typeface.MONOSPACE
    private val bold = Typeface.create(Typeface.MONOSPACE, Typeface.BOLD)
    private val text = Paint(Paint.ANTI_ALIAS_FLAG or Paint.SUBPIXEL_TEXT_FLAG)
    private val fill = Paint()
    private val outline = Paint().apply { style = Paint.Style.STROKE }
    private var run = CharArray(256)

    /** 글꼴이 실제로 고정폭인지. 아니면 ASCII도 한 글자씩 그린다. */
    private var isFixedWidth = true
    private var baseline = 0f
    private var stroke = 1f

    /** 글꼴이 그리는 `█`의 범위. 선 문자를 칸에 맞춰 늘리는 기준이다. */
    private val block = RectF()

    var cellWidth = 0f
        private set

    var cellHeight = 0f
        private set

    fun setTextSize(pixels: Float) {
        text.textSize = pixels
        text.textScaleX = 1f
        text.textSkewX = 0f
        text.typeface = regular
        cellWidth = text.measureText("M")
        isFixedWidth =
            listOf(regular, bold).all { typeface ->
                text.typeface = typeface
                abs(text.measureText(SAMPLE) - cellWidth * SAMPLE.length) < 0.5f
            }
        text.typeface = regular
        val metrics = text.fontMetrics
        cellHeight = ceil(metrics.descent - metrics.ascent)
        baseline = -metrics.ascent
        stroke = (pixels / 14).coerceAtLeast(1f)
        outline.strokeWidth = stroke
        val path = Path()
        text.getTextPath("█", 0, 1, 0f, 0f, path)
        path.computeBounds(block, true)
    }

    /** [composing]은 아직 보내지 않은 조합 중인 글자로, 커서 위치에 겹쳐 그린다. */
    fun draw(canvas: Canvas, screen: Screen, composing: String, isFocused: Boolean) {
        for (row in 0 until screen.rows) {
            drawBackgrounds(canvas, screen, row)
            drawTexts(canvas, screen, row)
        }
        // 위로 올려 보는 중이면 커서도 그만큼 아래에 있다.
        val row = screen.cursorRow + screen.scrollback
        if (row >= screen.rows) return
        if (composing.isNotEmpty()) {
            drawComposing(canvas, screen, row, composing)
        } else if (screen.isCursorVisible) {
            drawCursor(canvas, screen, row, isFocused)
        }
    }

    private fun drawBackgrounds(canvas: Canvas, screen: Screen, row: Int) {
        val offset = row * screen.cols
        var start = 0
        while (start < screen.cols) {
            val color = background(screen, offset + start)
            var end = start + 1
            while (end < screen.cols && background(screen, offset + end) == color) end++
            if (color != Palette.BACKGROUND) fillCells(canvas, row, start, end - start, color)
            start = end
        }
    }

    private fun drawTexts(canvas: Canvas, screen: Screen, row: Int) {
        val offset = row * screen.cols
        var col = 0
        while (col < screen.cols) {
            val cell = offset + col
            val isUnderlined = screen.has(cell, Attr.UNDERLINE)
            if (screen.codePoints[cell] == 0 && !isUnderlined) {
                col++
                continue
            }
            applyStyle(screen, cell)
            if (screen.codePoints[cell] in BOX_DRAWING && !block.isEmpty) {
                drawBox(canvas, screen.text(cell), row, col)
                if (isUnderlined) drawUnderline(canvas, row, col, 1)
                col++
                continue
            }
            if (!isPlain(screen, cell)) {
                val span = if (screen.has(cell, Attr.WIDE)) 2 else 1
                drawGlyph(canvas, screen.text(cell), row, col, span)
                if (isUnderlined) drawUnderline(canvas, row, col, span)
                col += span
                continue
            }
            var length = 0
            while (col + length < screen.cols) {
                val next = cell + length
                if (length > 0 && !(isPlain(screen, next) && hasSameStyle(screen, cell, next))) break
                if (length == run.size) run = run.copyOf(length * 2)
                run[length++] = screen.codePoints[next].let { if (it == 0) ' ' else it.toChar() }
                if (!isFixedWidth) break
            }
            canvas.drawText(run, 0, length, col * cellWidth, row * cellHeight + baseline, text)
            if (isUnderlined) drawUnderline(canvas, row, col, length)
            col += length
        }
    }

    /** 칸보다 넓으면 좁혀서, 좁으면 가운데에 그린다. */
    private fun drawGlyph(canvas: Canvas, glyph: String, row: Int, col: Int, span: Int) {
        val room = span * cellWidth
        val width = text.measureText(glyph)
        if (width > room) text.textScaleX = room / width
        val x = col * cellWidth + ((room - width) / 2).coerceAtLeast(0f)
        canvas.drawText(glyph, x, row * cellHeight + baseline, text)
        text.textScaleX = 1f
    }

    /**
     * 선과 블록 문자를 칸에 꽉 차게 그린다. 대체 글꼴의 높이는 칸보다 낮기도 해서, 그대로 그리면 표의 세로선이
     * 줄마다 끊어진다.
     */
    private fun drawBox(canvas: Canvas, glyph: String, row: Int, col: Int) {
        canvas.save()
        canvas.translate(left(col), row * cellHeight)
        canvas.scale((left(col + 1) - left(col)) / block.width(), cellHeight / block.height())
        text.textSkewX = 0f
        canvas.drawText(glyph, -block.left, -block.top, text)
        canvas.restore()
    }

    private fun drawUnderline(canvas: Canvas, row: Int, col: Int, span: Int) {
        fill.color = text.color
        val top = row * cellHeight + baseline + stroke
        canvas.drawRect(left(col), top, left(col + span), top + stroke, fill)
    }

    private fun drawCursor(canvas: Canvas, screen: Screen, row: Int, isFocused: Boolean) {
        val cell = row * screen.cols + screen.cursorCol
        val isWide = screen.has(cell, Attr.WIDE)
        val span = if (isWide) 2 else 1
        if (!isFocused) {
            outline.color = Palette.CURSOR
            val inset = stroke / 2
            canvas.drawRect(
                left(screen.cursorCol) + inset,
                row * cellHeight + inset,
                left(screen.cursorCol + span) - inset,
                (row + 1) * cellHeight - inset,
                outline,
            )
            return
        }
        fillCells(canvas, row, screen.cursorCol, span, Palette.CURSOR)
        if (screen.codePoints[cell] != 0) {
            applyStyle(screen, cell)
            text.color = Palette.BACKGROUND
            drawGlyph(canvas, screen.text(cell), row, screen.cursorCol, span)
        }
    }

    private fun drawComposing(canvas: Canvas, screen: Screen, row: Int, composing: String) {
        val span = CharWidth.of(composing)
        // 줄 끝에서는 화면 안에 다 보이도록 왼쪽으로 당긴다.
        var col = screen.cursorCol.coerceAtMost(screen.cols - span).coerceAtLeast(0)
        fillCells(canvas, row, col, span, COMPOSING_BACKGROUND)
        text.typeface = regular
        text.textSkewX = 0f
        text.color = Palette.FOREGROUND
        drawUnderline(canvas, row, col, span)
        composing.codePoints().forEach { codePoint ->
            val width = CharWidth.of(codePoint)
            drawGlyph(canvas, String(Character.toChars(codePoint)), row, col, width.coerceAtLeast(1))
            col += width
        }
    }

    private fun fillCells(canvas: Canvas, row: Int, col: Int, span: Int, color: Int) {
        fill.color = color
        canvas.drawRect(left(col), row * cellHeight, left(col + span), (row + 1) * cellHeight, fill)
    }

    /** 이웃한 배경 사이에 틈이 비치지 않도록 정수 픽셀에 맞춘 칸의 왼쪽 경계. */
    private fun left(col: Int): Float = (col * cellWidth).roundToInt().toFloat()

    private fun applyStyle(screen: Screen, cell: Int) {
        text.typeface = if (screen.has(cell, Attr.BOLD)) bold else regular
        text.textSkewX = if (screen.has(cell, Attr.ITALIC)) ITALIC_SKEW else 0f
        text.color = foreground(screen, cell)
    }

    private fun foreground(screen: Screen, cell: Int): Int {
        val isInverse = screen.has(cell, Attr.INVERSE)
        val color =
            if (isInverse) Palette.resolve(screen.bg[cell], Palette.BACKGROUND)
            else Palette.resolve(screen.fg[cell], Palette.FOREGROUND)
        return if (screen.has(cell, Attr.DIM)) Palette.dim(color, background(screen, cell)) else color
    }

    private fun background(screen: Screen, cell: Int): Int =
        if (screen.has(cell, Attr.INVERSE)) Palette.resolve(screen.fg[cell], Palette.FOREGROUND)
        else Palette.resolve(screen.bg[cell], Palette.BACKGROUND)

    private fun isPlain(screen: Screen, cell: Int): Boolean {
        val codePoint = screen.codePoints[cell]
        return (codePoint == 0 || codePoint in 0x20..0x7E) && cell !in screen.clusters
    }

    private fun hasSameStyle(screen: Screen, a: Int, b: Int): Boolean =
        screen.attributes[a] == screen.attributes[b] &&
            screen.fg[a] == screen.fg[b] &&
            screen.bg[a] == screen.bg[b]

    private companion object {
        /** 유니코드의 선 문자(U+2500)와 블록 요소(U+259F까지). */
        val BOX_DRAWING = 0x2500..0x259F
        const val SAMPLE = "iIlW0.@_"
        const val ITALIC_SKEW = -0.2f
        const val COMPOSING_BACKGROUND = 0xFF2B4A4D.toInt()
    }
}
