package com.rokpolar.otter.cli.terminal

data class GridSize(val cols: Int, val rows: Int) {
    companion object {
        /** 글자 폭이 소수라서 생기는 오차로 딱 맞는 마지막 칸을 버리지 않게 한다. */
        private const val TOLERANCE = 0.001f

        /** 주어진 영역에 온전히 들어가는 칸 수. 한 칸도 들어가지 않거나 배치 전이면 `null`. */
        fun fitting(width: Int, height: Int, cellWidth: Float, cellHeight: Float): GridSize? {
            if (cellWidth <= 0 || cellHeight <= 0) return null
            val cols = (width / cellWidth + TOLERANCE).toInt()
            val rows = (height / cellHeight + TOLERANCE).toInt()
            return if (cols >= 1 && rows >= 1) GridSize(cols, rows) else null
        }
    }
}
