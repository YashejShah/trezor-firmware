# flake8: noqa: F403,F405
from typing import Sequence

from trezor import utils
from trezor.crypto import random

from common import *  # isort:skip

if utils.USE_THP:
    import thp_common
    from mock_wire_interface import MockHID
    from storage import cache_thp
    from storage.cache_common import (
        CACHE_ENCRYPTED_KEYS_CHANNEL,
        CACHE_ENCRYPTED_KEYS_SESSION_THP,
    )
else:
    from storage import cache_codec
    from storage.cache_common import CACHE_ENCRYPTED_KEYS_CODEC

from storage import cache
from storage.cache_common import CACHE_ENCRYPTED_KEYS_SEEDLESS, EncryptableDataCache
from trezor import config


class TestStorageCacheEncryption(unittest.TestCase):

    if utils.USE_THP:
        keys = CACHE_ENCRYPTED_KEYS_SESSION_THP
        protocol_cache = cache_thp
        counter = 1
        channel_keys = CACHE_ENCRYPTED_KEYS_CHANNEL
    else:
        keys = CACHE_ENCRYPTED_KEYS_CODEC
        protocol_cache = cache_codec
    sessionless_keys = CACHE_ENCRYPTED_KEYS_SEEDLESS

    if utils.USE_THP:

        def setUpClass(self):
            super().__init__()

    def setUp(self):
        if utils.USE_THP:
            self.interface = MockHID()
            self.counter = 1

        config.init()
        config.wipe()
        cache.clear_all()
        if utils.USE_THP:
            self.channel = thp_common.get_new_channel(self.interface)

    def get_session(self) -> EncryptableDataCache:
        if utils.USE_THP:
            session = cache_thp.create_or_replace_session(
                self.channel.channel_cache, self.counter.to_bytes(1, "big")
            )
            self.counter += 1
        else:
            self.protocol_cache.start_session()
            session = self.protocol_cache.get_active_session()
            self.assertIsNotNone(session)
        self.assertIsInstance(session, EncryptableDataCache)
        return session

    def fill_encrypt_and_test(
        self, cache_instance: EncryptableDataCache, keys: Sequence[int]
    ) -> None:
        # fill the cache with random data and store the values for later comparison
        values = {}
        for key in keys:
            cache_instance.set(key, random.bytes(cache_instance._get_length(key)))
            values[key] = cache_instance.get(key)
            self.assertIsNotNone(values[key])

        # check that nonce and authentication tag are not set before encryption
        self.assertIsNone(cache_instance.nonce)
        self.assertIsNone(cache_instance.authentication_tag)

        cache_instance.encrypt()

        # check that nonce and authentication tag are set after encryption
        self.assertIsNotNone(cache_instance.nonce)
        self.assertIsNotNone(cache_instance.authentication_tag)

        # check that values changed retrieved during encryption
        for key in keys:
            self.assertNotEqual(values[key], cache_instance.get(key))

        cache_instance.decrypt()

        # check that values are the same after decryption
        for key in keys:
            self.assertEqual(values[key], cache_instance.get(key))

    def test_cache_encryption(self):
        session = self.get_session()
        self.fill_encrypt_and_test(session, self.keys)

    def test_cache_encryption_sessionless(self):
        sessionless_cache = cache._SESSIONLESS_CACHE
        self.assertIsNotNone(sessionless_cache)
        self.fill_encrypt_and_test(sessionless_cache, self.sessionless_keys)

    def test_cache_encryption_corrupted_nonce(self):
        session = self.get_session()
        for key in self.keys:
            session.set(key, random.bytes(session._get_length(key)))

        self.assertIsNone(session.nonce)
        self.assertIsNone(session.authentication_tag)

        session.encrypt()

        self.assertIsNotNone(session.nonce)
        self.assertIsNotNone(session.authentication_tag)

        # Corrupt the nonce and check that decryption fails
        session.nonce = random.bytes(len(session.nonce))

        with self.assertRaises(ValueError):
            session.decrypt()

        for key in self.keys:
            self.assertIsNone(session.get(key))
        self.assertIsNone(session.nonce)
        self.assertIsNone(session.authentication_tag)

    def test_cache_encryption_corrupted_authentication_tag(self):
        session = self.get_session()
        for key in self.keys:
            session.set(key, random.bytes(session._get_length(key)))

        self.assertIsNone(session.nonce)
        self.assertIsNone(session.authentication_tag)

        session.encrypt()

        self.assertIsNotNone(session.nonce)
        self.assertIsNotNone(session.authentication_tag)

        # Corrupt the authentication tag and check that decryption fails
        session.authentication_tag = random.bytes(len(session.authentication_tag))

        with self.assertRaises(ValueError):
            session.decrypt()

        for key in self.keys:
            self.assertIsNone(session.get(key))
        self.assertIsNone(session.nonce)
        self.assertIsNone(session.authentication_tag)

    def test_cache_encryption_double_encrypt(self):
        session = self.get_session()
        for key in self.keys:
            session.set(key, random.bytes(session._get_length(key)))

        self.assertIsNone(session.nonce)
        self.assertIsNone(session.authentication_tag)

        session.encrypt()

        self.assertIsNotNone(session.nonce)
        self.assertIsNotNone(session.authentication_tag)

        with self.assertRaises(ValueError):
            session.encrypt()

    def test_cache_encryption_double_decrypt(self):
        session = self.get_session()
        for key in self.keys:
            session.set(key, random.bytes(session._get_length(key)))

        self.assertIsNone(session.nonce)
        self.assertIsNone(session.authentication_tag)

        session.encrypt()

        self.assertIsNotNone(session.nonce)
        self.assertIsNotNone(session.authentication_tag)

        session.decrypt()

        with self.assertRaises(ValueError):
            session.decrypt()

    def test_cache_encryption_several_sessions(self):
        session1 = self.get_session()
        session1_id = session1.get_session_id()
        values1 = {}
        for key in self.keys:
            session1.set(key, random.bytes(session1._get_length(key)))
            values1[key] = session1.get(key)
            self.assertIsNotNone(values1[key])

        session2 = self.get_session()
        session2_id = session2.get_session_id()
        values2 = {}
        for key in self.keys:
            session2.set(key, random.bytes(session2._get_length(key)))
            values2[key] = session2.get(key)
            self.assertIsNotNone(values2[key])

        self.assertNotEqual(session1_id, session2_id)

        cache.encrypt_cache()

        self.assertIsNotNone(session1.nonce)
        self.assertIsNotNone(session1.authentication_tag)
        self.assertIsNotNone(session2.nonce)
        self.assertIsNotNone(session2.authentication_tag)

        for key in self.keys:
            self.assertNotEqual(values1[key], session1.get(key))
            self.assertNotEqual(values2[key], session2.get(key))

        cache.decrypt_cache()

        for key in self.keys:
            self.assertEqual(values1[key], session1.get(key))
            self.assertEqual(values2[key], session2.get(key))

        self.assertIsNone(session1.nonce)
        self.assertIsNone(session1.authentication_tag)
        self.assertIsNone(session2.nonce)
        self.assertIsNone(session2.authentication_tag)

    def test_cache_encryption_one_corrupted_session_does_not_affect_other_sessions(
        self,
    ):
        sessions = []
        values = []
        SESSION_COUNT = 3
        for _ in range(SESSION_COUNT):
            session = self.get_session()
            sessions.append(session)

            session_values = {}
            for key in self.keys:
                session.set(key, random.bytes(session._get_length(key)))
                session_values[key] = session.get(key)
            values.append(session_values)

        sessionless_cache = cache._SESSIONLESS_CACHE
        sessionless_values = {}
        for key in self.sessionless_keys:
            sessionless_cache.set(key, random.bytes(sessionless_cache._get_length(key)))
            sessionless_values[key] = sessionless_cache.get(key)

        cache.encrypt_cache()

        # Corrupt the second session
        sessions[1].nonce = random.bytes(len(sessions[1].nonce))

        cache.decrypt_cache()

        # First and third session should decrypt correctly
        for key in self.keys:
            self.assertEqual(values[0][key], sessions[0].get(key))
            self.assertEqual(values[2][key], sessions[2].get(key))
            # Corrupted session should not return any value
            self.assertIsNone(sessions[1].get(key))
        for key in self.sessionless_keys:
            # sessionless cache should also decrypt correctly
            self.assertEqual(sessionless_values[key], sessionless_cache.get(key))

        # All sessions should have their nonce and authentication tag cleared
        for session in sessions + [sessionless_cache]:
            self.assertIsNone(session.nonce)
            self.assertIsNone(session.authentication_tag)

    if utils.USE_THP:

        def test_cache_encryption_thp_channel(self):
            channel_cache = self.channel.channel_cache
            self.fill_encrypt_and_test(channel_cache, self.channel_keys)

    def test_cache_encryption_algorithm(self):
        from storage.device import get_device_secret
        from trezor.crypto import chacha20poly1305

        from apps.common.seed import Slip21Node

        # This test ensures that the encryption algorithm used in the cache is correct and consistent.
        session = self.get_session()
        values = {}
        for key in self.keys:
            session.set(key, random.bytes(session._get_length(key)))
            values[key] = session.get(key)
            self.assertIsNotNone(values[key])
        session.encrypt()

        # Decrypt the data manually using the same algorithm and parameters to verify correctness

        device_secret = get_device_secret()
        label = b"Cache encryption key"
        session_id = session.get_session_id()
        node = Slip21Node(seed=device_secret)
        node.derive_path([label, session_id])
        decryption_key = node.key()

        authentication_tag = session.authentication_tag
        nonce = session.nonce
        ctx = chacha20poly1305(decryption_key, nonce)
        for key in self.keys:
            encrypted_value = session.get(key)
            self.assertIsNotNone(encrypted_value)
            decrypted_value = ctx.decrypt(encrypted_value)
            self.assertEqual(values[key], decrypted_value)
        self.assertEqual(ctx.finish(), authentication_tag)


if __name__ == "__main__":
    unittest.main()
