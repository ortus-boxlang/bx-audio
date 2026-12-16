/**
 * [BoxLang]
 *
 * Copyright [2026] [Ortus Solutions, Corp]
 *
 * Licensed under the Apache License, Version 2.0 (the "License"); you may not use this file except in compliance with the
 * License. You may obtain a copy of the License at
 *
 * http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software distributed under the License is distributed on an "AS IS"
 * BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied. See the License for the specific language
 * governing permissions and limitations under the License.
 */
package ortus.boxlang.modules.audio;

import static com.google.common.truth.Truth.assertThat;
import static org.junit.jupiter.api.Assertions.assertThrows;

import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Test;

import ortus.boxlang.modules.audio.analysis.Silence;
import ortus.boxlang.modules.audio.types.AudioBuffer;
import ortus.boxlang.modules.audio.util.AudioException;

/**
 * Closing the breaks a voice makes inside a phrase, the maxGap argument of audioSpeak and audioSpeakCues
 */
public class CloseGapsTest {

	private static final int RATE = 1000;

	/**
	 * Sound of the given seconds, silence of the given seconds, and so on: a positive number is sound, a negative one is silence
	 */
	private static AudioBuffer build( double... seconds ) {
		int total = 0;
		for ( double s : seconds ) {
			total += ( int ) Math.round( Math.abs( s ) * RATE );
		}
		float[]	data	= new float[ total ];
		int		at		= 0;
		for ( double s : seconds ) {
			int length = ( int ) Math.round( Math.abs( s ) * RATE );
			if ( s > 0 ) {
				for ( int i = 0; i < length; i++ ) {
					data[ at + i ] = 0.5f;
				}
			}
			at += length;
		}
		return new AudioBuffer( new float[][] { data }, RATE );
	}

	@DisplayName( "A silence inside the speech is cut down to the limit" )
	@Test
	void testInnerGapShortened() {
		AudioBuffer result = Silence.closeGaps( build( 1.0, -0.5, 1.0 ), -50, 0.1 );
		assertThat( result.getDurationSeconds() ).isWithin( 0.02 ).of( 2.1 );
	}

	@DisplayName( "A limit of zero closes the gap" )
	@Test
	void testZeroClosesGap() {
		AudioBuffer result = Silence.closeGaps( build( 1.0, -0.5, 1.0 ), -50, 0 );
		assertThat( result.getDurationSeconds() ).isWithin( 0.02 ).of( 2.0 );
	}

	@DisplayName( "Silence at the start and the end is left alone" )
	@Test
	void testEndsKept() {
		AudioBuffer result = Silence.closeGaps( build( -0.4, 1.0, -0.4 ), -50, 0.05 );
		assertThat( result.getDurationSeconds() ).isWithin( 0.001 ).of( 1.8 );
	}

	@DisplayName( "A gap shorter than the limit is kept as it is" )
	@Test
	void testShortGapKept() {
		AudioBuffer audio = build( 1.0, -0.05, 1.0 );
		assertThat( Silence.closeGaps( audio, -50, 0.1 ) ).isSameInstanceAs( audio );
	}

	@DisplayName( "Several gaps are all cut down" )
	@Test
	void testManyGaps() {
		AudioBuffer result = Silence.closeGaps( build( 0.5, -0.4, 0.5, -0.4, 0.5 ), -50, 0.1 );
		assertThat( result.getDurationSeconds() ).isWithin( 0.02 ).of( 1.7 );
	}

	@DisplayName( "A negative limit is refused" )
	@Test
	void testNegativeRefused() {
		assertThrows( AudioException.class, () -> Silence.closeGaps( build( 1.0 ), -50, -1 ) );
	}
}
