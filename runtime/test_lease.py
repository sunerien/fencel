import unittest

from execution import Lease


class LeaseTests(unittest.TestCase):
    def test_ttl_survives_restart_and_clock_steps(self):
        lease = Lease(1900, 1000, 10)
        self.assertEqual(lease.sample(1000, 10, False), (900, 300))
        self.assertEqual(lease.sample(999, 909, True), (1, 300))
        self.assertEqual(lease.sample(999, 910, True)[0], 0)
        self.assertEqual(Lease(1900, 1850, 1).sample(1850, 1, False), (50, 300))
        self.assertEqual(Lease(1900, 1900, 1).sample(1900, 1, True)[0], 0)
        self.assertEqual(Lease(1900, 1100, 1).sample(2000, 1, True)[0], 0)
        self.assertEqual(Lease(1900, 1100, 1).sample(1000, 801, True)[0], 0)

    def test_forward_then_backward_step_cannot_refill_the_budget(self):
        lease = Lease(1900, 1000, 1)
        self.assertEqual(lease.sample(1880, 3, True)[0], 20)
        self.assertEqual(lease.sample(1001, 4, True)[0], 19)

    def test_idle_counts_only_inactive_time(self):
        lease = Lease(1900, 1000, 5)
        self.assertEqual(lease.sample(1100, 304, False)[1], 1)
        self.assertEqual(lease.sample(1101, 305, False)[1], 0)
        live = Lease(1900, 1000, 5)
        for tick in (10, 301, 601):
            self.assertEqual(live.sample(1100, tick, True)[1], 300)
        self.assertEqual(live.sample(1200, 900, False)[1], 1)
        self.assertEqual(live.sample(1200, 901, False)[1], 0)
