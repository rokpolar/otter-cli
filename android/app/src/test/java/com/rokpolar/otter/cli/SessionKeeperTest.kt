package com.rokpolar.otter.cli

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Test

class SessionKeeperTest {
    private class FakeTimer : SessionKeeper.Timer {
        var millis: Long? = null
        private var action = {}

        override fun start(millis: Long, action: () -> Unit) {
            this.millis = millis
            this.action = action
        }

        override fun cancel() {
            millis = null
        }

        fun fire() = action()
    }

    private val timer = FakeTimer()
    private val service = mutableListOf<Boolean>()
    private var expired = 0
    private val keeper = SessionKeeper(timer, { service += it }, { expired++ })
    private val ready = ConsoleState.Ready("web1", false, false)

    @Test
    fun serviceRunsOnlyWhileAnAccessoryIsConnected() {
        keeper.onActivityShown()
        keeper.onStateChanged(ConsoleState.Connecting, true)
        assertEquals(emptyList<Boolean>(), service)
        keeper.onStateChanged(ready, true)
        keeper.onStateChanged(ready.copy(hostname = "web2"), true)
        keeper.onStateChanged(ConsoleState.Waiting(), true)
        assertEquals(listOf(true, false), service)
        keeper.onStateChanged(ready, false)
        assertEquals(listOf(true, false), service)
    }

    @Test
    fun leavingTheScreenStartsTheLimitAndReturningClearsIt() {
        keeper.onActivityShown()
        keeper.onStateChanged(ready, true)
        assertNull(timer.millis)
        keeper.onActivityHidden()
        assertEquals(15 * 60_000L, timer.millis)
        keeper.onActivityShown()
        assertNull(timer.millis)
        keeper.onActivityHidden()
        timer.fire()
        assertEquals(1, expired)
        keeper.onStateChanged(ConsoleState.Waiting(), true)
        assertNull(timer.millis)
    }

    /** 새 액티비티가 나타난 뒤에 이전 액티비티가 사라져도 뒤로 간 것이 아니다. */
    @Test
    fun overlappingActivitiesAreNotTheBackground() {
        keeper.onActivityShown()
        keeper.onStateChanged(ready, true)
        keeper.onActivityShown()
        keeper.onActivityHidden()
        assertNull(timer.millis)
    }

    @Test
    fun connectingInTheBackgroundIsLimitedAndRetriesTheService() {
        keeper.onStateChanged(ready, true)
        assertNotNull(timer.millis)
        keeper.onActivityShown()
        assertNull(timer.millis)
        assertEquals(listOf(true, true), service)
    }
}
