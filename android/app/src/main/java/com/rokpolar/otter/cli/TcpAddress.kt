package com.rokpolar.otter.cli

data class TcpAddress(val host: String, val port: Int) {
    companion object {
        /** 에뮬레이터에서 본 개발 컴퓨터. */
        const val DEFAULT = "10.0.2.2:27184"

        /** `호스트:포트`. IPv6는 `[::1]:27184`처럼 대괄호로 감싼다. */
        fun parse(text: String): TcpAddress? {
            val trimmed = text.trim()
            val host = trimmed.substringBeforeLast(':', "").removeSurrounding("[", "]")
            val port = trimmed.substringAfterLast(':').toIntOrNull()?.takeIf { it in 1..65535 }
            return if (host.isEmpty() || port == null) null else TcpAddress(host, port)
        }
    }
}
